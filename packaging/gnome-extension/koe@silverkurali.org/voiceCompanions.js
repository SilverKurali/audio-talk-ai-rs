import {deliveryMotion} from './voiceCatMotion.js';

export const companions = [
    {id: 'cat', name: 'KOE 猫', action: '叼来纸条'},
    {id: 'gemini', name: 'Gemini', action: '星光传送'},
    {id: 'chatgpt', name: 'ChatGPT', action: '白龙纸飞机'},
    {id: 'deepseek', name: 'DeepSeek', action: '饭碗寻宝'},
    {id: 'claude', name: 'Claude', action: '翻书取签'},
    {id: 'grok', name: 'Grok', action: '一锤定音'},
];

// Installed sprite sheets are lossless WebP. Loose checkouts and older
// installations have PNGs. Resolve this only when opening a sheet, never per frame.
export function companionSheet(directory, id, suffix = '') {
    if (id === 'cat')
        return directory.get_child('koe.png');
    const packaged = directory.get_child(id + suffix + '.webp');
    return packaged.query_exists(null) ? packaged : directory.get_child(id + suffix + '.png');
}

export const selectableCompanion = id => companions.find(c => c.id === id);
export const companionFor = id => selectableCompanion(id) ?? companions[0];
// New clients send the intent separately, regardless of nickname or wording.
export const animationSlot = (commands, animated) => Array.isArray(animated)
    ? commands.findIndex((_, i) => animated[i] === true)
    : commands.findIndex(c => c.startsWith('猫'));

const mix = (from, to, s) => from + (to - from) * s;
const smooth = u => u <= 0 ? 0 : u >= 1 ? 1 : u * u * (3 - 2 * u);

// The contact pose is timed to the exact frame the paper is released.
// Reuse alternating footsteps on the approach, never during the reaction.
function drawingAt(id, t, toss, land, exit, hasText) {
    if (t < 290) return 0;
    if (t < 880) return [1, 0, 2, 0, 1][Math.floor((t - 290) / 118)];
    if (t < toss - 345) return 0;
    if (!hasText) return t < toss - 70 ? (id === 'chatgpt' ? 0 : 3) : 8;
    if (t < toss - 166) return 3;
    if (t < toss) return 4;
    // The whale catches the rice immediately. The other characters
    // follow the flying note before starting the second part of the move.
    if (t < Math.min(land - 275, toss + (id === 'deepseek' ? 210 : 520))) return 5;
    if (t < land + 70) return 6;
    if (t < exit + 190 || id === 'grok') return 7;
    return 6;
}

// Coordinates relative to the card's lower left corner in logical pixels.
// The drawings and the paper use the same clock, including after dropped frames.
export function companionMotion(id, width, goalX, goalY, hasText) {
    if (companionFor(id).id === 'cat')
        return deliveryMotion(width, goalX, goalY, hasText);

    const dir = goalX >= Math.min(width / 2, 190) ? 1 : -1;
    const margin = Math.min(width / 2, 100);
    const stop = Math.min(width - margin, Math.max(margin, goalX - dir * 92));
    const start = Math.min(width - margin, Math.max(margin, stop - dir * 153));
    const toss = {deepseek: 1750, claude: 1660, grok: 1540, gemini: 1480, chatgpt: 1550}[id];
    // The illustrated launch pose of each character has a different
    // hand position, measured from its body centre in logical pixels.
    const [handX, handY] = {
        gemini: [54, -30], chatgpt: [44, -1], deepseek: [50, -34],
        claude: [50, -12], grok: [43, 52],
    }[id];
    const land = toss + (hasText ? Math.max(740, (85 - goalY) * 3.2) : 180);
    const exit = land + 720;
    const duration = exit + 540;

    function pose(t) {
        const ease = (a, b) => smooth((t - a) / (b - a));
        const beat = (a, b, c) => ease(a, b) - ease(b, c);
        const visible = ease(50, 470) - ease(exit + 50, duration);
        const walk = ease(250, 960);
        const bounce = Math.sin(Math.PI * walk);
        const step = Math.sin((t - 230) / 236 * Math.PI);
        const flying = id === 'chatgpt' || id === 'gemini';
        const wind = beat(toss - 500, toss - 220, toss);
        const launch = hasText ? beat(toss - 180, toss, toss + 240) : 0;
        const cheer = hasText ? beat(land - 110, land + 235, exit + 225) : 0;
        const puzzle = hasText ? 0 : beat(toss - 250, land - 20, exit + 125);
        const x = mix(start, stop, walk) + dir * (3 * beat(800, 960, 1090) - 5 * wind);
        const y = 88 + (1 - visible) * 164 + 4 * wind - 5 * launch
            - bounce * (flying ? 11 : 7 * Math.abs(step)) - 5 * cheer
            - 5 * beat(310, 455, 630) - 5 * beat(exit - 100, exit + 45, exit + 190);
        // Paper clears the near cheek first. After release, only the fixed
        // launch point and the measured chip position drive its trajectory.
        const flight = ease(toss, land);
        const arc = Math.sin(Math.PI * flight);
        const drift = ease(toss, toss + 210);
        const along = ease(toss + 140, land);
        const note = hasText ? {
            x: t < toss ? x + dir * handX :
                mix(stop + dir * mix(handX, 73, drift), goalX, along) + dir * 12 * arc,
            y: t < toss ? y + handY : mix(83 + handY, goalY, flight) - 6 * arc,
            size: ease(toss - 30, toss + 75) * (1 - ease(land - 145, land + 65)),
            angle: dir * (0.24 - 0.65 * arc + 0.3 * wind),
        } : null;
        return {
            id, t, x, y, dir, visible, note, cheer, puzzle, flight,
            frame: drawingAt(id, t, toss, land, exit, hasText),
            gate: id === 'gemini' && hasText ? beat(toss - 470, toss - 55, toss + 460) : 0,
            impact: id === 'grok' && hasText ? beat(toss - 80, toss, toss + 210) : 0,
            portal: beat(0, 180, 710) + beat(exit - 120, exit + 340, duration),
            glow: hasText ? beat(land - 120, land, land + 460) : 0,
            landed: ease(land - 100, land + 110),
        };
    }
    return {pose, toss, land, duration};
}
