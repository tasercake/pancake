// Inlined into the document so the cover and its error handling have no network dependency.
const screen = document.getElementById("startup");
const status = document.getElementById("status");
const progress = document.getElementById("startup-progress");
const percent = document.getElementById("startup-percent");
const diagnostic = document.getElementById("startup-error");
const continueButton = document.getElementById("startup-continue");
const workspace = document.getElementById("workspace");
const modules = {
    workspace: { size: Number(screen.dataset.workspaceBytes), bytes: 0, stage: "downloading" },
    engine: { size: Number(screen.dataset.engineBytes), bytes: 0, stage: "downloading" },
};
let computeError = "";
let workspaceError = "";

document.getElementById("startup-reload").addEventListener("click", () => location.reload());
continueButton.addEventListener("click", () => {
    screen.hidden = true;
    workspace.inert = false;
    const target = document.querySelector("#accessibility[role=dialog] button:not(:disabled)")
        ?? document.getElementById("canvas");
    target.focus({ preventScroll: true });
});

function say(message) {
    if (status.textContent !== message) status.textContent = message;
}

function update() {
    if (screen.hidden || screen.inert) return;
    const { workspace: ui, engine } = modules;
    const uiReady = ui.stage === "ready";
    const engineReady = engine.stage === "ready";
    if (workspaceError || computeError) {
        say(workspaceError ? "Couldn’t open Pancake Stacker." : "Couldn’t start the compute engine.");
        progress.hidden = percent.hidden = true;
        diagnostic.hidden = false;
        const message = workspaceError || computeError;
        if (diagnostic.textContent !== message) diagnostic.textContent = message;
        screen.querySelector(".startup-actions").hidden = false;
        continueButton.hidden = !uiReady || Boolean(workspaceError);
        return;
    }
    // Downloaded bytes account for 90 points. The renderer and qualified engine
    // each release another five, independently of how long they take to start.
    const downloaded = (ui.bytes + engine.bytes) / (ui.size + engine.size);
    const value = Math.floor(90 * downloaded) + 5 * Number(uiReady) + 5 * Number(engineReady);
    if (value === 100) {
        workspace.inert = false;
        say("Ready");
        screen.inert = true;
        screen.dataset.state = "ready";
        if (matchMedia("(prefers-reduced-motion: reduce)").matches) screen.hidden = true;
        else screen.addEventListener("animationend", () => { screen.hidden = true; }, { once: true });
    } else if (ui.stage === "downloading") {
        say("Loading workspace…");
    } else if (engine.stage === "downloading") {
        say("Loading compute engine…");
    } else if (engine.stage === "preparing") {
        say("Checking WebGPU…");
    } else {
        say("Preparing workspace…");
    }
    if (progress.value !== value) {
        progress.value = value;
        percent.textContent = value + "%";
    }
}

function advance(name, stage) {
    const module = modules[name];
    module.bytes = module.size;
    module.stage = stage;
    update();
}

try {
    // The build fingerprints this URL together with its relative imports.
    const { open } = await import(document.getElementById("startup-host").href);
    await open({
        download(name, bytes) {
            const module = modules[name];
            module.bytes = Math.max(module.bytes, Math.min(bytes, module.size));
            update();
        },
        preparing: name => advance(name, "preparing"),
        ready: name => advance(name, "ready"),
        computeFailed(message) {
            computeError = message || "WebGPU or the compute worker is unavailable.";
            update();
        },
    });
} catch (error) {
    workspaceError = (error instanceof Error ? error.message : String(error)) || "The workspace is unavailable.";
    update();
}
