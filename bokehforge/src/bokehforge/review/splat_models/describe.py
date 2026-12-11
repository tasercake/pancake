"""Expand a subject prompt with visible features using the installed language model."""

import json
from pathlib import Path
import sys

import torch
from transformers import AutoModelForCausalLM, AutoTokenizer


INSTRUCTIONS = (
    "You are the copy editor of a photographic specimen atlas. Translate the user’s specimen name into one "
    "concrete visual description for a photographer. Explain the silhouette and arrangement of its visible "
    "parts, attachment points, and the distinctive surface structure of its exact subtype. Spell out the "
    "geometry implied by technical words. Preserve the given materials and colors. Use 25 to 45 words, "
    "one specimen, no camera jargon or props. Output only the final caption."
)


def describe(root, prompt, max_tokens):
    tokenizer = AutoTokenizer.from_pretrained(root / "tokenizer", local_files_only=True)
    model = AutoModelForCausalLM.from_pretrained(
        root / "text_encoder", torch_dtype=torch.bfloat16, local_files_only=True, device_map="cuda",
    ).eval()
    text = tokenizer.apply_chat_template(
        [{"role": "system", "content": INSTRUCTIONS}, {"role": "user", "content": prompt}],
        tokenize=False, add_generation_prompt=True, enable_thinking=True,
    )
    inputs = tokenizer(text, return_tensors="pt").to("cuda")
    with torch.inference_mode():
        tokens = model.generate(
            **inputs, max_new_tokens=max_tokens, do_sample=False, pad_token_id=tokenizer.eos_token_id,
        )
    generated = tokens[0, inputs.input_ids.shape[1]:]
    answer = tokenizer.decode(generated, skip_special_tokens=True)
    _, separator, caption = answer.rpartition("</think>")
    return caption.strip() if separator and caption.strip() else prompt


if __name__ == "__main__":
    job = json.load(sys.stdin)
    print(describe(Path(sys.argv[1]), job["prompt"], job["max_tokens"]))
