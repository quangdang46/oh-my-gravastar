// Example Rhai effect script (docs/effect-scripts.md).
// A travelling rainbow wave with a seeded sparkle layer.
// Run offline:  omg kb916 light script render examples/effect-script.rhai --at 1.5
// Play:         omg kb916 light script play examples/effect-script.rhai --yes
fn key(t, i, x, y) {
    let hue = fract(x * 0.8 + y * 0.25 - t * 0.15);
    let base = hsv(hue, 0.85, 0.35 + 0.45 * wave(t, 0.5, x));
    let sparkle = noise(42, i, floor(t * 4.0));
    if sparkle > 0.97 {
        gradient(base, color(255, 255, 255), 0.8)
    } else {
        base
    }
}
