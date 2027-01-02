// Logical pixels relative to the lower edge of the card. No frame counters:
// a missed redraw must not move the paper out of sync with the cat.
const clamp = x => Math.max(0, Math.min(1, x));
const mix = (a, b, t) => a + (b - a) * t;
function ease(t, a, b) {
    const u = clamp((t - a) / (b - a));
    return u * u * (3 - 2 * u);
}
function pulse(t, a, peak, b) {
    return ease(t, a, peak) - ease(t, peak, b);
}

export function deliveryMotion(width, goalX, goalY, hasText) {
    const dir = goalX < width / 2 ? -1 : 1;
    const from = dir > 0 ? 62 : width - 62;
    const to = Math.max(56, Math.min(width - 56, goalX - dir * 34));
    const distance = Math.abs(to - from);
    const start = 620;
    const brake = start + Math.round(Math.max(940, 2.65 * distance));
    const toss = brake + 380;
    const land = toss + (hasText ? Math.round(Math.max(640, (40 - goalY) * 2.6)) : 340);
    const leave = land + 375;
    const duration = leave + 585;
    const strides = Math.max(3, Math.round(distance / 82));

    function pose(t) {
        const run = ease(t, start, brake);
        const speed = Math.sin(Math.PI * clamp((t - start) / (brake - start)));
        const stride = run * strides * 2 * Math.PI;
        const hop = (1 - Math.cos(stride)) * 0.5 * speed;
        const push = pulse(t, start - 140, start, start + 155);
        const stop = pulse(t, brake - 130, brake, brake + 180);
        const x = mix(from, to, run) + dir * (6 * stop - 3 * push);
        // Ears first, a brief moment to look around, then a spring out of the portal.
        const y = 96 - 18 * ease(t, 50, 240) - 40 * ease(t, 255, 526)
            - 4 * pulse(t, 310, 480, 570) + 3 * push + 3 * stop - 6 * hop
            - 5 * pulse(t, leave - 110, leave + 50, leave + 210)
            + 58 * ease(t, leave + 50, leave + 465);
        const chin = hasText ? 3 * pulse(t, brake + 75, toss - 135, toss - 30)
            - 6 * pulse(t, toss - 125, toss, toss + 280) : 0;
        const mouth = {x: x + dir * 15, y: y + chin};
        // Nudge the note out past the whiskers before it starts to float up.
        const swing = pulse(t, toss, toss + 175, land);
        const flight = ease(t, toss + 90, land);
        const arc = Math.sin(Math.PI * flight);
        // Freeze the launch point after release. The cat can nod without pulling
        // the airborne note backwards. Its top edge is the bite point.
        const note = hasText ? {
            x: t <= toss ? mouth.x : mix(to + dir * 15, goalX, flight) + dir * 36 * swing,
            y: t <= toss ? mouth.y : mix(32, goalY, flight) - 7 * arc,
            angle: dir * (0.16 * (1 - flight) + speed * 0.26 * Math.sin(stride - 0.6) - 0.54 * arc),
            size: (1 + 0.16 * arc) * (1 - ease(t, land - 150, land + 75)),
        } : null;
        const wave = hasText ? pulse(t, land - 100, land + 140, leave) : 0;
        return {
            x, y, dir, speed, stride, hop, chin, mouth, note, wave,
            shrug: hasText ? 0 : ease(t, brake + 100, toss) - ease(t, land + 70, leave),
            squash: 0.13 * (push + stop) - 0.1 * hop,
            tail: Math.sin(t / 155) * 4 + speed * Math.sin(stride - 0.8) * 7,
            blink: Math.max(pulse(t, start - 110, start - 55, start + 5),
                pulse(t, land - 35, land + 75, land + 210)),
            portal: pulse(t, 0, 180, start + 75) + pulse(t, leave - 105, leave + 260, duration),
            glow: hasText ? pulse(t, land - 130, land + 20, land + 385) : 0,
            landed: ease(t, land - 100, land + 100),
        };
    }
    return {pose, start, brake, toss, land, duration};
}
