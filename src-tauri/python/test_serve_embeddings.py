import base64
import struct
import unittest

from serve_embeddings import RequestError, respond


def fake_embed(texts):
    return [[0.6, 0.0, 0.8] for _ in texts], 2 * len(texts)


class ServeEmbeddingsTests(unittest.TestCase):
    def test_openai_shape_for_string_and_list(self):
        one = respond(fake_embed, {"model": "m", "input": "a"})
        self.assertEqual(one["data"], [{"object": "embedding", "index": 0, "embedding": [0.6, 0.0, 0.8]}])
        self.assertEqual(one["model"], "m")
        many = respond(fake_embed, {"input": ["a", "b"]})
        self.assertEqual([d["index"] for d in many["data"]], [0, 1])
        self.assertEqual(many["usage"], {"prompt_tokens": 4, "total_tokens": 4})

    def test_base64_and_dimensions(self):
        result = respond(fake_embed, {"input": "a", "encoding_format": "base64", "dimensions": 2})
        self.assertEqual(struct.unpack("<2f", base64.b64decode(result["data"][0]["embedding"])), (1.0, 0.0))

    def test_bad_requests_are_rejected(self):
        for body in ([], {}, {"input": []}, {"input": ""}, {"input": [1, 2]},
                     {"input": {"image_url": "file:///etc/passwd"}},
                     {"input": "a", "encoding_format": "hex"},
                     {"input": "a", "dimensions": 0}, {"input": "a", "dimensions": 4}):
            with self.subTest(body=body), self.assertRaises(RequestError):
                respond(fake_embed, body)


if __name__ == "__main__":
    unittest.main()
