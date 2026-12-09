export const ACCENT_KEY = "bokehforge.review.accent";
export const DEFAULT_ACCENT = "#ffffff";
const CHANNEL_WEIGHTS = [0.2126, 0.7152, 0.0722];

export function storedAccent() {
  try {
    const value = localStorage.getItem(ACCENT_KEY);
    if (/^#[a-f0-9]{6}$/i.test(value ?? "")) return value;
  } catch {
    // A local origin can run with storage disabled.
  }
  return DEFAULT_ACCENT;
}

export function rememberedURL(key) {
  try {
    return sessionStorage.getItem(key);
  } catch {
    return null;
  }
}

export function rememberURL(key, path) {
  try {
    sessionStorage.setItem(key, path);
  } catch {
    // Navigation still works when session storage is disabled.
  }
}

function luminance(channels) {
  return channels.reduce((result, value, index) => {
    const srgb = value / 255;
    const linear = srgb <= 0.04045 ? srgb / 12.92 : ((srgb + 0.055) / 1.055) ** 2.4;
    return result + linear * CHANNEL_WEIGHTS[index];
  }, 0);
}

export function applyAccent(value) {
  const channels = value.match(/[a-f0-9]{2}/gi).map((pair) => parseInt(pair, 16));
  const field = luminance([0x34, 0x34, 0x34]);
  let applied = channels;
  for (let step = 1; (luminance(applied) + 0.05) / (field + 0.05) < 4.5; step++) {
    applied = channels.map((value) => Math.round(value + (255 - value) * step / 255));
  }
  const light = luminance(applied) + 0.05;
  const ink = light / 0.05 >= 1.05 / light ? "#000000" : "#ffffff";
  const accent = "#" + applied.map((part) => part.toString(16).padStart(2, "0")).join("");
  document.documentElement.style.setProperty("--accent", accent);
  document.documentElement.style.setProperty("--accent-ink", ink);
}
