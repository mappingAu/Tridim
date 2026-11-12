// Example animation curve used by a custom camera preset. Curves take t in
// [0,1] and return a shaped t; the compositor then interpolates the camera.
fn curve(t) {
    // Critically damped ease-out: fast response, no overshoot.
    if t >= 1.0 { return 1.0; }
    1.0 - (1.0 - t) * (1.0 - t) * (1.0 - t)
}
