// Transparent key drawings in row-major order. Cell boundaries are measured
// in the original PNG. Anchors are [body centre X, ground Y, reference height]
// so a raised arm, swinging prop or trailing tail never shifts the feet.
export const sheets = {
    gemini: {
        size: [1254, 1254],
        columns: [0, 416, 834, 1254],
        rows: [0, 399, 819, 1254],
        anchors: [
            [220, 383, 377], [621, 383, 377], [1044, 383, 376],
            [222, 803, 377], [620, 805, 379], [1040, 806, 390],
            [224, 1238, 404], [627, 1238, 404], [1044, 1239, 402],
        ],
    },
    claude: {
        size: [1254, 1254],
        columns: [0, 416, 830, 1254],
        rows: [0, 398, 820, 1254],
        anchors: [
            [225, 374, 365], [619, 380, 371], [1016, 376, 370],
            [229, 804, 383], [624, 804, 385], [1025, 805, 389],
            [228, 1224, 383], [621, 1224, 380], [1025, 1224, 388],
        ],
    },
    deepseek: {
        size: [1254, 1254],
        columns: [0, 409, 812, 1254],
        rows: [0, 403, 820, 1254],
        anchors: [
            [216, 385, 379], [611, 386, 374], [1025, 387, 380],
            [221, 801, 377], [621, 801, 378], [1019, 801, 383],
            [220, 1224, 382], [622, 1224, 382], [1032, 1224, 384],
        ],
    },
    grok: {
        size: [1254, 1254],
        columns: [0, 420, 834, 1254],
        rows: [0, 400, 817, 1254],
        anchors: [
            [225, 381, 374], [627, 379, 373], [1037, 378, 370],
            [216, 787, 382], [623, 790, 382], [1033, 792, 383],
            [223, 1233, 395], [628, 1232, 394], [1054, 1231, 379],
        ],
    },
    chatgpt: {
        size: [1254, 1254],
        columns: [0, 402, 831, 1254],
        rows: [0, 392, 812, 1254],
        anchors: [
            [239, 376, 368], [639, 352, 365], [1056, 371, 369],
            [237, 791, 381], [641, 793, 381], [1048, 782, 382],
            [237, 1210, 378], [640, 1209, 370], [1050, 1208, 376],
        ],
    },
};

// A separate texture keeps the original delivery timing and poses untouched.
export const reactions = {
    claude: {
        size: [1254, 1254],
        columns: [0, 411, 848, 1254],
        rows: [0, 407, 827, 1254],
        anchors: [
            [221, 393, 387], [615, 393, 388], [1031, 393, 388],
            [219, 813, 391], [611, 813, 390], [1031, 814, 390],
            [221, 1231, 391], [618, 1231, 388], [1031, 1231, 388],
        ],
    },
    grok: {
        size: [1254, 1254],
        columns: [0, 391, 814, 1254],
        // The hammer swing extends further right than either adjacent pose.
        swingColumns: [0, 386, 868, 1254],
        rows: [0, 409, 814, 1254],
        anchors: [
            [216, 395, 378], [615, 387, 378], [1002, 387, 377],
            [207, 809, 385], [625, 807, 380], [1030, 808, 378],
            [205, 1238, 393], [617, 1238, 389], [1033, 1238, 415],
        ],
    },
    deepseek: {
        size: [1254, 1254],
        columns: [0, 401, 854, 1254],
        rows: [0, 395, 811, 1254],
        anchors: [
            [211, 382, 373], [611, 382, 377], [1034, 381, 377],
            [211, 796, 386], [608, 795, 384], [1035, 796, 386],
            [215, 1218, 389], [615, 1218, 388], [1038, 1218, 389],
        ],
    },
    chatgpt: {
        size: [1254, 1254],
        columns: [0, 379, 815, 1254],
        rows: [0, 389, 794, 1254],
        anchors: [
            [243, 376, 373], [633, 376, 373], [1020, 374, 370],
            [245, 781, 377], [624, 783, 378], [1026, 780, 378],
            [243, 1199, 392], [627, 1199, 391], [1026, 1199, 392],
        ],
    },
    gemini: {
        size: [1254, 1254],
        columns: [0, 389, 857, 1254],
        rows: [0, 394, 798, 1254],
        anchors: [
            [214, 384, 377], [623, 385, 380], [1043, 384, 379],
            [220, 786, 383], [622, 782, 380], [1053, 789, 387],
            [218, 1218, 406], [628, 1219, 411], [1054, 1221, 410],
        ],
    },
};

export function reactionSprite(p) {
    return spritePose({...p, dir: 1}, reactions);
}

export function spritePose(p, source = sheets) {
    const {rows, anchors} = source[p.id];
    const col = p.frame % 3;
    const row = Math.floor(p.frame / 3);
    const columns = row === 1 && source[p.id].swingColumns
        ? source[p.id].swingColumns : source[p.id].columns;
    const [cx, floor, height] = anchors[p.frame];
    const zoom = 148 / height;
    return {
        clip: [columns[col], rows[row], columns[col + 1] - columns[col], rows[row + 1] - rows[row]],
        left: p.x - p.dir * cx * zoom,
        top: p.y + 74 - floor * zoom,
        scaleX: zoom * p.dir, scaleY: zoom,
    };
}

function sparkle(cr, x, y, size, rgb) {
    if (size < 0.1)
        return;
    cr.save();
    cr.translate(x, y);
    cr.scale(size, size);
    cr.moveTo(0, -1.3);
    cr.curveTo(.16, -.24, .23, -.19, 1, 0);
    cr.curveTo(.23, .19, .16, .24, 0, 1.3);
    cr.curveTo(-.16, .24, -.23, .19, -1, 0);
    cr.curveTo(-.23, -.19, -.16, -.24, 0, -1.3);
    cr.setSourceRGB(...rgb);
    cr.fill();
    cr.restore();
}

const gold = [1, .81, .37], mint = [.55, 1, .86], white = [1, 1, 1];
function drawPaper(cr, {note, id, dir, flight}) {
    if (!note || note.size < .01)
        return;
    cr.save();
    cr.translate(note.x, note.y);
    cr.scale(dir * note.size, note.size);
    cr.rotate(dir * note.angle);
    cr.setLineJoin(1);
    cr.setLineWidth(1.4);
    const fill = color => {
        cr.closePath();
        cr.setSourceRGB(...color);
        cr.fillPreserve();
        cr.setSourceRGB(.1, .13, .28);
        cr.stroke();
    };
    if (id === 'chatgpt') {
        cr.moveTo(-16, -3);
        cr.lineTo(16, -12);
        cr.lineTo(-1, 11);
        cr.lineTo(-4, 4);
        fill(mint);
        cr.moveTo(-4, 3);
        cr.lineTo(16, -12);
        cr.lineTo(-1, 6);
        cr.lineTo(-5, 10);
        fill(white);
    } else {
        cr.moveTo(-9, -11);
        cr.lineTo(4, -11);
        cr.lineTo(9, -6);
        cr.lineTo(9, 11);
        cr.lineTo(-9, 11);
        fill(mint);
        cr.moveTo(4, -11);
        cr.lineTo(4, -6);
        cr.lineTo(9, -6);
        fill(white);
        sparkle(cr, 0, 1, 6, white);
    }
    cr.restore();
    const trail = Math.sin(flight * Math.PI);
    for (let i = 1; i <= 4; i++)
        sparkle(cr, note.x - dir * (10 + i * 4), note.y + 6 * i + (i % 2) * 8,
            (5 - i) * trail, i % 2 ? mint : white);
}

// Only particles and the flying payload are procedural. All acting comes
// from the character's own key drawings, including the missed delivery.
export function drawEffects(cr, p) {
    const {x, y, dir, t, cheer, gate, impact, portal} = p;
    if (portal > 0) {
        for (let k = -3; k <= 3; k++)
            sparkle(cr, x + 16 * k, 162 - portal * (k % 2 ? 14 : 5), portal * (4 - Math.abs(k) * .4), mint);
    }
    if (gate > 0) {
        const gx = x + 54 * dir, gy = y - 30;
        const radius = gate * 22;
        cr.setLineWidth(1.6);
        cr.setSourceRGBA(.87, .78, 1, gate);
        cr.arc(gx, gy, radius, 0, Math.PI * 2);
        cr.stroke();
        for (let i = 0; i < 6; i++) {
            const angle = t / 182 + i * Math.PI / 3;
            sparkle(cr, gx + radius * Math.cos(angle), gy + radius * Math.sin(angle),
                gate * (i % 2 ? 5 : 3), i % 2 ? white : gold);
        }
    }
    for (const side of [-1, 1]) {
        sparkle(cr, x + side * 74, y - 22 + 26 * side, 7 * cheer, gold);
        sparkle(cr, x + side * 81, y - 11 + 26 * side, 4.5 * cheer, white);
        sparkle(cr, x + 53 * dir, y + 45 + 15 * side, 8 * impact, gold);
    }
    drawPaper(cr, p);
}

// Small accents occupy the outside of the silhouette. No text, clipboard
// contents or microphone levels are required to render these.
export function drawReactionFX(cr, p) {
    const {mode, accent, ms} = p;
    if (accent < .01)
        return;
    const tau = Math.PI * 2;
    const turn = ms / 1000;
    const stroke = (color, width) => {
        cr.setSourceRGB(...color);
        cr.setLineWidth(width);
        cr.stroke();
    };
    const heart = (x, y, r) => {
        cr.save();
        cr.translate(x, y);
        cr.scale(r, r);
        cr.moveTo(0, .9);
        cr.curveTo(-2, -.4, -.7, -1.55, 0, -.64);
        cr.curveTo(.7, -1.55, 2, -.4, 0, .9);
        cr.setSourceRGB(1, .45, .61);
        cr.fillPreserve();
        stroke(white, .14);
        cr.restore();
    };
    cr.save();
    cr.setLineCap(1);
    cr.setLineJoin(1);
    if (mode === 'idle') {
        const phase = turn % 2.8 / 2.8;
        const size = 6 * Math.sin(phase * Math.PI) * accent;
        const x = 158 + 14 * phase, y = 43 - 22 * phase;
        if (size > .5) {
            cr.moveTo(x - size, y - size);
            cr.lineTo(x + size, y - size);
            cr.lineTo(x - size, y + size);
            cr.lineTo(x + size, y + size);
            stroke([.25,.20,.43], 4);
            cr.moveTo(x - size, y - size);
            cr.lineTo(x + size, y - size);
            cr.lineTo(x - size, y + size);
            cr.lineTo(x + size, y + size);
            stroke([.88, .82, 1], 2);
        }
    } else if (mode === 'listen') {
        for (const side of [-1, 1]) {
            for (let i = 0; i < 3; i++) {
                const h = 2 + (3 + 6 * Math.abs(Math.cos(ms / 220 + i * 1.3))) * (i === 1 ? 1 : .65);
                const x = 100 + side * (75 + i * 7);
                cr.moveTo(x, 84 - h);
                cr.lineTo(x, 84 + h);
                stroke([.08,.32,.36], 6);
                cr.moveTo(x, 84 - h);
                cr.lineTo(x, 84 + h);
                stroke(mint, 3);
            }
        }
    } else if (mode === 'think') {
        for (let i = 0; i < 3; i++) {
            const h = Math.max(0, Math.sin(ms / 220 - i * .95));
            cr.arc(153 + 12 * i, 34 - 6 * h, 4.1, 0, tau);
            cr.setSourceRGB(...(h > .5 ? gold : white));
            cr.fillPreserve();
            stroke([.25,.19,.38], 1.9);
        }
    } else if (mode === 'rewind') {
        for (let i = 0; i < 2; i++) {
            const x = 10 + 14 * i + 15 * (1 - accent);
            cr.moveTo(x, 46);
            cr.lineTo(x + 13, 36);
            cr.lineTo(x + 13, 56);
            cr.closePath();
            cr.setSourceRGBA(...mint, accent);
            cr.fillPreserve();
            cr.setSourceRGBA(.13, .17, .28, accent);
            cr.setLineWidth(2);
            cr.stroke();
        }
        for (let i = 0; i < 5; i++) {
            const a = Math.PI * (1.3 - .63 * accent) + .16 * i;
            sparkle(cr, 100 + 85 * Math.cos(a), 100 + 85 * Math.sin(a), accent * (6 - i), gold);
        }
    } else if (mode === 'secret') {
        for (let i = 0; i < 10; i++) {
            const a = i * tau / 10 + turn * 1.6;
            const r = 76 + Math.sin(i + ms / 250) * 9;
            sparkle(cr, 100 + r * Math.cos(a), 100 + r * Math.sin(a),
                (i % 2 ? 4 : 7) * accent, i % 2 ? white : gold);
        }
        if (p.id === 'cat') {
            // The cat catches a golden fish between the raised paws.
            cr.save();
            cr.translate(111, 121 - 28 * Math.max(0, 1 - ms / 500));
            cr.rotate(Math.sin(ms / 62) * .14);
            cr.scale(accent, accent);
            cr.moveTo(-8, 0);
            cr.lineTo(-21, -7);
            cr.lineTo(-21, 7);
            cr.closePath();
            cr.setSourceRGB(...gold);
            cr.fillPreserve();
            stroke([.19,.13,.19], 1.8);
            cr.moveTo(-13, 0);
            cr.curveTo(1, -14, 16, -11, 21, 0);
            cr.curveTo(16, 11, 1, 14, -13, 0);
            cr.setSourceRGB(...gold);
            cr.fillPreserve();
            stroke([.19,.13,.19], 1.8);
            cr.arc(11, -2, 2, 0, tau);
            cr.fill();
            cr.restore();
        }
    } else if (mode === 'carry' || mode === 'tap') {
        heart(160 + 11 * accent, 64 - 28 * Math.min(1, turn), 10 * accent);
        sparkle(cr, 31, 100 - 16 * accent, 7 * accent, gold);
    }
    cr.restore();
}
