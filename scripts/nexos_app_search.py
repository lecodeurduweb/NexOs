"""Search public GitHub repositories with explicit application keywords."""
import json
import re
import urllib.parse
import urllib.request

REPOSITORY_NAME = re.compile(r"[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+")


def search_apps(query, opener):
    if not isinstance(query, str) or not re.fullmatch(r"[a-zA-Z0-9][a-zA-Z0-9 ._+-]{0,79}", query):
        raise ValueError("invalid_app_query")
    params = urllib.parse.urlencode({"q": query + " in:name,description is:public", "per_page": 5})
    request = urllib.request.Request("https://api.github.com/search/repositories?" + params, headers={
        "Accept": "application/vnd.github+json",
        "User-Agent": "NexOS-Control/1.0",
    })
    with opener.open(request, timeout=6) as response:
        payload = json.loads(response.read(256 * 1024))
    results = []
    for item in payload.get("items", [])[:5]:
        name = item.get("full_name", "")
        if not REPOSITORY_NAME.fullmatch(name):
            continue
        results.append({
            "name": name,
            "url": "https://github.com/" + name,
            "description": str(item.get("description") or "")[:300],
            "language": str(item.get("language") or "")[:32],
        })
    return results
