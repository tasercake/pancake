"""Generate and frame a studio view for Stackroom’s prompt-conditioned splats."""

import json
import os
from pathlib import Path
import re
import subprocess

import numpy as np
from scipy import ndimage


_SENTENCE = re.compile(r"(?<=[.!?])\s+")
_LENGTH = re.compile(r"\b\d+(?:\.\d+)?\s*[cm]m\b", re.I)
_CAPTURE_ROLE = re.compile(
    r"\b(?:camera|views?|viewpoint|orientations?|angles?|framing|field\s+of\s+view|"
    r"closest\s+(?:\d+(?:\.\d+)?\s*[cm]m\s+)?(?:vertical\s+)?field|focus(?:\s+sweep)?|"
    r"softboxes?|lighting|stills|focus stacks|window-like light|field light)\b",
    re.I,
)
_VISIBLE_CLAUSE = re.compile(r"\b(?:reveal(?:s|ing)?|resolving|showing)\s+(.+)", re.I)


def photographic_prompt(brief, prefix):
    text = _LENGTH.sub("", brief, count=1)
    first, *rest = _SENTENCE.split(text.strip())
    visual = [first]
    for sentence in rest:
        if not _CAPTURE_ROLE.search(sentence):
            visual.append(sentence)
            continue
        detail = _VISIBLE_CLAUSE.search(sentence)
        if detail and not _CAPTURE_ROLE.search(detail[1]):
            visual.append(detail[1][0].upper() + detail[1][1:])
    return f"{prefix} {' '.join(' '.join(visual).split())}"


def subject_phrase(description, runtime):
    python = runtime / "subject-parser/venv/bin/python"
    parser = Path(__file__).with_name("subject_phrase.py")
    env = {name: value for name, value in os.environ.items() if name != "PYTHONPATH"}
    result = subprocess.run([str(python), str(parser)], input=json.dumps([description]),
                            text=True, capture_output=True, check=True, env=env, timeout=12)
    phrase, = json.loads(result.stdout)
    return phrase


def central_subject_alpha(alpha):
    labels, _ = ndimage.label(alpha >= 128)
    sizes = np.bincount(labels.ravel())
    sizes[0] = 0
    large = np.flatnonzero(sizes >= max(60, .12 * sizes.max()))
    if len(large) < 3:
        return alpha
    y, x = np.ogrid[:alpha.shape[0], :alpha.shape[1]]
    radius = (x / alpha.shape[1] - .5)**2 + (y / alpha.shape[0] - .5)**2
    center_weight = np.exp(-7 * radius) * (alpha / 255.)
    scores = np.bincount(labels.ravel(), weights=center_weight.ravel())
    selected = large[np.argmax(scores[large])]
    distance = ndimage.distance_transform_edt(labels != selected)
    keep = distance <= .045 * min(alpha.shape)
    return np.where(keep, alpha, 0).astype(np.uint8)


class UnusableForeground(ValueError):
    """The generated image has no dependable foreground matte."""


def frame_photo(image, alpha, fill):
    from PIL import Image

    foreground = image
    if alpha is not None:
        rows, cols = np.where(alpha >= 166)
        if len(rows) < .005 * alpha.size or len(rows) > .92 * alpha.size:
            raise UnusableForeground("The newly generated image has no isolated foreground")
        foreground = image.copy()
        foreground.putalpha(Image.fromarray(alpha))
        border = 5
        foreground = foreground.crop((cols.min() - border, rows.min() - border,
                                      cols.max() + border + 1, rows.max() + border + 1))
    scale = fill * min(image.width / foreground.width, image.height / foreground.height)
    foreground = foreground.resize(
        (max(1, round(foreground.width * scale)), max(1, round(foreground.height * scale))),
        Image.Resampling.LANCZOS,
    )
    canvas = Image.new("RGB", image.size, (120, 120, 120))
    origin = ((image.width - foreground.width) // 2, (image.height - foreground.height) // 2)
    canvas.paste(foreground, origin, foreground.getchannel("A") if alpha is not None else None)
    return canvas


def center_subject(image, model_folder, settings):
    import torch
    import torch.nn.functional as F
    from transformers import AutoModelForImageSegmentation

    model = AutoModelForImageSegmentation.from_pretrained(
        model_folder, local_files_only=True, trust_remote_code=True).cuda().eval()
    pixels = torch.as_tensor(np.array(image), device="cuda").permute(2, 0, 1)[None].float() / 255
    pixels = F.interpolate(pixels, size=(512, 512), mode="bilinear", align_corners=False)
    mean = pixels.new_tensor([.485, .456, .406])[None, :, None, None]
    sigma = pixels.new_tensor([.229, .224, .225])[None, :, None, None]
    with torch.inference_mode():
        logits = model((pixels - mean) / sigma)[-1]
        alpha = F.interpolate(logits.sigmoid(), size=(image.height, image.width),
                              mode="bilinear", align_corners=False)[0, 0].cpu().numpy()
    alpha = central_subject_alpha(np.rint(alpha * 255).astype(np.uint8))
    return frame_photo(image, alpha, settings["framing_fraction"])


def image_from_text(models, prompt, seed, output, settings):
    import torch
    from diffusers import SanaSprintPipeline

    pipe = SanaSprintPipeline.from_pretrained(
        models / "sana", local_files_only=True, use_safetensors=True, torch_dtype=torch.bfloat16,
    ).to("cuda")
    size = settings["image_size"]
    image = pipe(
        prompt=prompt, height=size, width=size, guidance_scale=settings["image_guidance"],
        num_inference_steps=settings["image_steps"], intermediate_timesteps=None,
        generator=torch.Generator(device="cuda").manual_seed(seed),
    ).images[0]
    image.save(output)
    return image
