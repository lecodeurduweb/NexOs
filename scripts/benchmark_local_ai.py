#!/usr/bin/env python3
"""Measure local GGUF load time, first token latency, and generation speed."""
import argparse
import json
import statistics
from time import perf_counter

from llama_cpp import Llama


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("model")
    parser.add_argument("--threads", type=int, default=2)
    parser.add_argument("--runs", type=int, default=3)
    args = parser.parse_args()
    if args.runs < 1 or args.threads < 1:
        parser.error("--runs and --threads must be positive")

    start = perf_counter()
    model = Llama(model_path=args.model, n_ctx=8192, n_threads=args.threads, verbose=False)
    load = perf_counter() - start
    results = []
    for run in range(args.runs + 1):
        model.reset()
        messages = [{"role": "user", "content": (
            f"Essai {run + 1}. En français, explique en quatre étapes comment diagnostiquer "
            "une connexion réseau lente sur un serveur, sans modifier sa configuration."
        )}]
        start = perf_counter()
        first = None
        chunks = []
        for event in model.create_chat_completion(messages=messages, max_tokens=96, temperature=0, stream=True):
            text = event["choices"][0]["delta"].get("content")
            if text:
                if first is None:
                    first = perf_counter()
                chunks.append(text)
        elapsed = perf_counter() - start
        if first is None:
            raise RuntimeError("The model generated no text")
        tokens = len(model.tokenize("".join(chunks).encode(), add_bos=False))
        results.append({"first_text_seconds": round(first - start, 3),
                        "seconds": round(elapsed, 3),
                        "output_tokens": tokens,
                        "tokens_per_second": round(tokens / elapsed, 2)})
    print(json.dumps({"load_seconds": round(load, 3), "threads": args.threads, "cold": results[0],
                      "warm": results[1:], "warm_median_tokens_per_second": statistics.median(
                          sample["tokens_per_second"] for sample in results[1:])}, indent=2))


if __name__ == "__main__":
    main()
