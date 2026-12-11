"""Generate the studio photograph in the local CUDA runtime."""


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
