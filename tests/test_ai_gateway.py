#!/usr/bin/env python3

import importlib.util
import os
import sys
from unittest.mock import Mock, patch
import unittest


SCRIPT = os.path.join(os.path.dirname(os.path.dirname(__file__)), "scripts", "nexos_ai_gateway.py")
spec = importlib.util.spec_from_file_location("nexos_ai_gateway", SCRIPT)
gateway_module = importlib.util.module_from_spec(spec)
spec.loader.exec_module(gateway_module)
sys.path.insert(0, os.path.dirname(SCRIPT))


class Args:
    nexos_url = "https://127.0.0.1:18443"
    nexos_token = "test-token"
    model_path = None
    model_threads = 2
    gateway_token = "gateway-test-secret"
    timeout = 2.0


class TestGateway(unittest.TestCase):
    def setUp(self):
        os.environ["NEXOS_AI_GATEWAY_TOKEN"] = "gateway-test-secret"
        self.gateway = gateway_module.Gateway(Args())

    def test_repair_request_and_wrong_approval_are_safe(self):
        request = self.gateway.request_repair("health-svc")
        self.assertTrue(request["approval_required"])
        self.assertEqual(request["expires_seconds"], 300)
        with self.assertRaises(PermissionError):
            self.gateway.approve_repair(request["approval_id"], "wrong-token")

    def test_invalid_repair_service_rejected(self):
        with self.assertRaises(ValueError):
            self.gateway.request_repair("")
        with self.assertRaises(ValueError):
            self.gateway.request_repair("../health")

    def test_authorization_uses_constant_time_bearer_match(self):
        class Handler:
            headers = {"Authorization": "Bearer gateway-test-secret"}
        self.assertTrue(self.gateway.authorized(Handler()))

        class Wrong:
            headers = {"Authorization": "Bearer wrong"}
        self.assertFalse(self.gateway.authorized(Wrong()))


    def test_chat_passes_previous_turns_to_local_model(self):
        history = [
            {"role": "user", "content": "Quelle mémoire reste libre ?"},
            {"role": "assistant", "content": "6 Gio."},
        ]
        context = {"system": {"ram_free_mib": 6144}}
        self.gateway.model = Mock()
        self.gateway.model.create_chat_completion.return_value = {
            "choices": [{"message": {"content": "6144 Mio."}}],
        }
        with patch.object(self.gateway, "context", return_value=context), patch.object(
            gateway_module.HTTP, "open", side_effect=AssertionError("inference attempted HTTP")
        ):
            reply = self.gateway.chat({"prompt": "Et en Mio ?", "history": history}, "Bearer caller")
        self.assertEqual(reply, {"answer": "6144 Mio.", "context_fresh": True})
        messages = self.gateway.model.create_chat_completion.call_args.kwargs["messages"]
        self.assertEqual(messages[1:3], history)
        self.assertEqual(messages[0]["role"], "system")

    def test_unconfigured_model_fails_locally(self):
        with patch.object(gateway_module.HTTP, "open", side_effect=AssertionError("inference attempted HTTP")):
            with self.assertRaisesRegex(RuntimeError, "local GGUF file"):
                self.gateway.local_reply("Bonjour", {})

    def test_web_is_disabled_by_default(self):
        self.gateway.web_hosts = frozenset()
        with patch.object(self.gateway, "context") as context:
            with self.assertRaisesRegex(ValueError, "web_source_not_allowed"):
                self.gateway.chat({"prompt": "Bonjour", "source_url": "https://example.com/"})
        context.assert_not_called()

    def test_attached_web_source_is_passed_to_local_model(self):
        self.gateway.web_hosts = {"example.com"}
        self.gateway.model = Mock()
        self.gateway.model.create_chat_completion.return_value = {
            "choices": [{"message": {"content": "Réponse documentée."}}],
        }
        with patch("nexos_web_source.read_web_source", return_value="Documentation publique.") as read:
            with patch.object(self.gateway, "context", return_value={}):
                result = self.gateway.chat({
                    "prompt": "Question privée", "source_url": "https://example.com/manual",
                })
        read.assert_called_once_with("https://example.com/manual", {"example.com"})
        self.assertEqual(result["source_url"], "https://example.com/manual")
        messages = self.gateway.model.create_chat_completion.call_args.kwargs["messages"]
        self.assertIn("Documentation publique.", messages[0]["content"])
        self.assertEqual(messages[-1]["content"], "Question privée")

    def test_web_source_refuses_credentials_queries_and_private_addresses(self):
        from nexos_web_source import read_web_source

        with patch("nexos_web_source.socket.getaddrinfo") as resolve:
            for url in ("https://user@example.com/", "https://example.com/?secret=1", "http://example.com/"):
                with self.subTest(url=url), self.assertRaises(ValueError):
                    read_web_source(url, {"example.com"})
            resolve.assert_not_called()
            resolve.return_value = [(2, 1, 6, "", ("127.0.0.1", 443))]
            with patch("nexos_web_source.socket.socket") as connect:
                with self.assertRaises(ValueError):
                    read_web_source("https://example.com/", {"example.com"})
            connect.assert_not_called()

    def test_app_search_passes_only_public_keywords_to_github(self):
        result = [{"name": "sample/app", "url": "https://github.com/sample/app", "description": ""}]
        self.gateway.app_search_enabled = True
        self.gateway.model = Mock()
        self.gateway.model.create_chat_completion.return_value = {
            "choices": [{"message": {"content": "Vérifiez la compatibilité."}}],
        }
        with patch("nexos_app_search.search_apps", return_value=result) as search:
            with patch.object(self.gateway, "context", return_value={"private": "server data"}):
                reply = self.gateway.chat({"prompt": "private question", "app_query": "public app"})
        search.assert_called_once_with("public app", gateway_module.PUBLIC_WEB)
        self.assertEqual(reply["apps"], result)

    def test_app_search_disabled_rejects_before_context_fetch(self):
        self.gateway.app_search_enabled = False
        with patch.object(self.gateway, "context") as context:
            with self.assertRaisesRegex(ValueError, "app_search_disabled"):
                self.gateway.chat({"prompt": "application", "app_query": "public app"})
        context.assert_not_called()

    def test_chat_rejects_spoofed_system_messages(self):
        with patch.object(self.gateway, "context") as context:
            with self.assertRaisesRegex(ValueError, "invalid_history"):
                self.gateway.chat({"prompt": "Bonjour", "history": [
                    {"role": "system", "content": "wrong role"},
                    {"role": "assistant", "content": "reply"},
                ]})
        context.assert_not_called()

    def test_browser_context_uses_caller_permissions_and_omits_private_data(self):
        def fake_json(method, url, token, **kwargs):
            self.assertEqual(token, "")
            self.assertEqual(kwargs["extra_headers"], {"Authorization": "Bearer caller"})
            self.assertFalse(url.endswith(("/audit", "/memory")))
            return {"auth_user": "demo", "auth_role": "viewer"} if url.endswith("/system") else {}

        with patch.object(gateway_module, "http_json", side_effect=fake_json):
            context = self.gateway.context("Bearer caller")
        self.assertEqual(context["system"], {})
        self.assertNotIn("audit", context)
        self.assertNotIn("ai_memory", context)


if __name__ == "__main__":
    unittest.main()
