"""OpenAI-compatible /v1/embeddings for one local MLX embedding model.

mlx-lm only generates text, so embedding models are loaded with mlx-vlm's
library. Text only: mlx-vlm's own server also fetches image URLs and paths named
in a request, which must not be reachable through LLMeter's gateway.
"""
import argparse
import base64
from http.server import BaseHTTPRequestHandler, HTTPServer
import json
from pathlib import Path
import struct
import sys
import traceback

BATCH_SIZE = 16


class RequestError(ValueError):
    """The request is wrong; reported to the client as 400."""


def load(model_dir, max_tokens):
    """Return embed(texts) -> (vectors, token_count) for the model in model_dir."""
    import mlx.core as mx
    from mlx_vlm.embedding_loader import load_embedding_model
    from transformers import AutoTokenizer

    model = load_embedding_model(Path(model_dir))
    tokenizer = AutoTokenizer.from_pretrained(model_dir)
    limit = min(max_tokens, int(tokenizer.model_max_length or max_tokens))

    def embed(texts):
        lengths = [len(ids) for ids in tokenizer(texts)["input_ids"]]
        if max(lengths) > limit:
            raise RequestError(f"An input has {max(lengths)} tokens; this model accepts at most {limit}.")
        vectors = []
        for start in range(0, len(texts), BATCH_SIZE):
            batch = tokenizer(texts[start:start + BATCH_SIZE], padding=True, return_tensors="np")
            output = model(mx.array(batch["input_ids"]), attention_mask=mx.array(batch["attention_mask"]))
            embeddings = getattr(output, "text_embeds", None)
            if embeddings is None:
                raise RuntimeError("The model does not produce text embeddings.")
            vectors.extend(embeddings.astype(mx.float32).tolist())
        mx.clear_cache()
        return vectors, sum(lengths)

    return embed


def shorten(vector, dimensions):
    """Matryoshka truncation: keep the first values and restore unit length."""
    vector = vector[:dimensions]
    norm = sum(x * x for x in vector) ** 0.5
    return [x / norm for x in vector] if norm else vector


def respond(embed, body):
    if not isinstance(body, dict):
        raise RequestError("The request must be a JSON object.")
    texts = body.get("input")
    if isinstance(texts, str):
        texts = [texts]
    if not isinstance(texts, list) or not texts or not all(isinstance(t, str) and t for t in texts):
        raise RequestError("`input` must be a non-empty string or a list of non-empty strings.")
    encoding = body.get("encoding_format") or "float"
    if encoding not in ("float", "base64"):
        raise RequestError("`encoding_format` must be float or base64.")
    dimensions = body.get("dimensions")
    if dimensions is not None and (type(dimensions) is not int or dimensions < 1):
        raise RequestError("`dimensions` must be a positive integer.")

    vectors, tokens = embed(texts)
    if dimensions is not None:
        if dimensions > len(vectors[0]):
            raise RequestError(f"`dimensions` must be at most {len(vectors[0])}.")
        vectors = [shorten(v, dimensions) for v in vectors]
    if encoding == "base64":
        vectors = [base64.b64encode(struct.pack(f"<{len(v)}f", *v)).decode() for v in vectors]
    return {
        "object": "list",
        "data": [{"object": "embedding", "index": i, "embedding": v} for i, v in enumerate(vectors)],
        "model": body.get("model"),
        "usage": {"prompt_tokens": tokens, "total_tokens": tokens},
    }


def make_handler(embed):
    class Handler(BaseHTTPRequestHandler):
        def reply(self, status, payload):
            data = json.dumps(payload).encode()
            self.send_response(status)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)

        def fail(self, status, message):
            self.reply(status, {"error": {"message": message}})

        def do_GET(self):
            if self.path == "/health":
                self.reply(200, {"status": "ok"})
            else:
                self.fail(404, "Not found.")

        def do_POST(self):
            if self.path != "/v1/embeddings":
                return self.fail(404, "This model only serves /v1/embeddings.")
            try:
                body = json.loads(self.rfile.read(int(self.headers.get("Content-Length") or 0)))
                result = respond(embed, body)
            except (RequestError, json.JSONDecodeError, UnicodeDecodeError) as error:
                return self.fail(400, str(error))
            except Exception as error:
                traceback.print_exc()
                return self.fail(500, f"Embedding failed: {error}")
            self.reply(200, result)

        def log_message(self, *args):
            pass  # LLMeter logs each request itself.

    return Handler


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--model", required=True)
    parser.add_argument("--host", default="127.0.0.1")
    parser.add_argument("--port", type=int, required=True)
    parser.add_argument("--max-tokens", type=int, default=8192)
    args = parser.parse_args()
    try:
        embed = load(args.model, args.max_tokens)
        embed(["warm up"])
    except Exception as error:
        traceback.print_exc()
        # model_runtime.rs reads this line to report why the load failed.
        print(f"embedding model load failed: {type(error).__name__}: {error}", file=sys.stderr, flush=True)
        sys.exit(1)
    # Listening only now means /health answers once the model is ready.
    HTTPServer((args.host, args.port), make_handler(embed)).serve_forever()


if __name__ == "__main__":
    main()
