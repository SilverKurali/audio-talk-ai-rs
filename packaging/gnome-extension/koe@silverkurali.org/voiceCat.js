import Clutter from 'gi://Clutter';
import St from 'gi://St';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';

import {deliveryMotion} from './voiceCatMotion.js';

const INK = [0.14, 0.17, 0.23];
const CREAM = [1, 0.97, 0.89];
const PEACH = [1, 0.68, 0.39];
const PINK = [1, 0.55, 0.55];
const MINT = [0.46, 0.93, 0.79];
const WHITE = [1, 1, 1];
const FLOOR = 63;

function drawDelivery(cr, p, target, holdsNote) {
    const {goalX, goalY, width, height} = target;
    const fill = (color, outline = 0) => {
        cr.setSourceRGB(...color);
        if (!outline)
            return cr.fill();
        cr.fillPreserve();
        cr.setSourceRGB(...INK);
        cr.setLineWidth(outline);
        cr.stroke();
    };
    const oval = (x, y, rx, ry, color, outline = 0, opacity = 1) => {
        cr.save();
        cr.translate(x, y);
        cr.scale(rx, ry);
        cr.arc(0, 0, 1, 0, 2 * Math.PI);
        cr.restore();
        if (opacity === 1)
            return fill(color, outline);
        cr.setSourceRGBA(...color, opacity);
        cr.fill();
    };
    const line = (color, width, x, y, ...points) => {
        cr.moveTo(x, y);
        if (points.length === 6)
            cr.curveTo(...points);
        else
            cr.lineTo(...points);
        cr.setSourceRGB(...color);
        cr.setLineWidth(width);
        cr.stroke();
    };
    const spark = (x, y, radius, color) => {
        if (radius < 0.2)
            return;
        for (let i = 0; i < 8; i++) {
            const angle = i * Math.PI / 4;
            const r = i % 2 ? radius * 0.32 : radius;
            cr.lineTo(x + r * Math.cos(angle), y + 1.25 * r * Math.sin(angle));
        }
        cr.closePath();
        fill(color);
    };
    cr.setLineCap(1);
    cr.setLineJoin(1);
    const {x, y, dir, speed, stride, hop, wave, shrug} = p;
    const step = Math.sin(stride) * speed;

    // A moving shadow grounds the strides. Ears and note share one clipping
    // plane, so the paper only shows up after the cat has lifted its head.
    oval(x, FLOOR, 25 - 6 * hop, 3.3, INK, 0, Math.max(0, 0.19 - (y - 38) / 290));
    if (p.portal > 0) {
        oval(x, FLOOR, 36 * p.portal, 5 * p.portal, MINT, 0, 0.8 * p.portal);
        oval(x, FLOOR, 32 * p.portal, 3 * p.portal, INK, 0, 0.83 * p.portal);
    }
    cr.save();
    cr.rectangle(0, goalY - 40, cr.clipExtents()[2], FLOOR - goalY + 40);
    cr.clip();
    cr.save();
    cr.translate(x, y);
    cr.scale(dir, 1);

    // The tail trails the body, with a soft bend on each landing.
    const tail = [-19, 11, -48, 16, -49, -9 + p.tail, -39, -6 + p.tail];
    line(INK, 10.5, ...tail);
    line(PEACH, 7, ...tail);
    oval(-40, -6 + p.tail, 3.5, 3.5, CREAM);
    // Far paws move opposite to the near pair.
    for (const side of [-1, 1])
        oval(-7 + side * (11 - 8 * step), 19 - 3 * hop, 5.4, 4.4, PEACH, 1.6);
    cr.save();
    cr.translate(-7, 10);
    cr.scale(1 + p.squash, 1 - p.squash);
    oval(0, 0, 20, 12, CREAM, 1.9);
    oval(-11, -3, 7, 6, PEACH);
    cr.restore();

    // Trailing scarf, collar and bell.
    cr.moveTo(-5, 7);
    cr.curveTo(-17, 0, -20, 10, -32, 2 - p.tail * 0.45);
    cr.lineTo(-27, 9 - p.tail * 0.45);
    cr.curveTo(-20, 13, -14, 6, -6, 13);
    cr.closePath();
    fill(MINT, 1.4);
    oval(2, 8, 15, 5, MINT, 1.6);
    oval(7 - speed * 3, 13, 3.7, 3.7, [1, 0.79, 0.24], 1.3);
    oval(6 - speed * 3, 12, 1.25, 1.25, WHITE);
    for (const side of [-1, 1]) {
        const lift = Math.max(0, -side * step);
        oval(-6 + side * (13 + 8 * step), 20 - 4 * lift, 6.3, 4.6, CREAM, 1.6);
    }

    // The chin is animated independently of the body for the wind-up and toss.
    cr.save();
    cr.translate(0, p.chin);
    for (const side of [-1, 1]) {
        cr.save();
        cr.translate(5 + side * 12, -16);
        cr.scale(side, 1);
        cr.rotate(0.12 * step + 0.18 * wave);
        cr.moveTo(-7, -1);
        cr.curveTo(-2, -8, 4, -15, 7, -13);
        cr.curveTo(9, -11, 9, -3, 9, 5);
        cr.closePath();
        fill(side < 0 ? PEACH : CREAM, 1.9);
        cr.moveTo(-1, -3);
        cr.lineTo(5.5, -9);
        cr.lineTo(6.5, 0);
        fill(PINK);
        cr.restore();
    }
    oval(5, -6, 22, 16.4, CREAM, 1.9);
    // Calico fringe and cheek markings.
    cr.moveTo(-11, -16);
    cr.curveTo(-7, -20, 0, -22, 6, -21.4);
    cr.curveTo(5, -15, -4, -11, -11, -16);
    fill(PEACH);
    for (const side of [-1, 1]) {
        const eye = 11 + side * 8.1 - 4 * wave;
        const shut = Math.max(p.blink, side > 0 ? wave : 0);
        if (shut < 0.78) {
            oval(eye, -7, 2.55, 3.9 * (1 - shut), INK);
            oval(eye + 0.65, -8.3 + shut, 0.97, 0.97, WHITE);
        } else {
            line(INK, 1.6, eye - 2.9, -6, eye - 1, -9, eye + 1, -9, eye + 2.9, -6);
        }
        oval(eye + side * 2.8, -1.9, 3.7, 1.95, PINK);
        const cheek = side > 0 ? 25 : -12;
        line(INK, 1.15, cheek, -2.4, cheek + 6 * side, -3.6);
        line(INK, 1.15, cheek, 0.6, cheek + 5 * side, 2.2);
    }
    oval(12 - 4 * wave, -3.1, 1.95, 1.4, INK);
    if (!holdsNote)
        line(INK, 1.45, 8 - 4 * wave, -0.3, 9 - 4 * wave, 3, 14 - 4 * wave, 3, 16 - 4 * wave, -0.3);
    cr.restore();

    for (const side of [-1, 1]) {
        const raised = side > 0 ? Math.max(shrug, wave) : shrug;
        if (raised <= 0)
            continue;
        const reach = Math.min(1, 5 * raised);
        const px = side * (12 + 11 * raised) + 4;
        const py = 15 - 14 * raised - 4 * wave * Math.sin(wave * 8);
        line(INK, 9 * reach, side * 10, 14, px, py);
        line(CREAM, 6 * reach, side * 10, 14, px, py);
        oval(px, py, 5.3 * reach, 5.5 * reach, CREAM, 1.5 * reach);
        oval(px, py + 0.6, 2.6 * reach, 2.1 * reach, PINK);
    }
    cr.restore();

    if (p.note?.size > 0.01) {
        cr.save();
        cr.translate(p.note.x, p.note.y);
        cr.rotate(p.note.angle);
        cr.scale(p.note.size, p.note.size);
        cr.moveTo(-11, 0);
        cr.lineTo(6, 0);
        cr.lineTo(12, 6);
        cr.lineTo(12, 17);
        cr.lineTo(-11, 17);
        cr.closePath();
        fill(MINT, 1.65);
        cr.moveTo(6, 0);
        cr.lineTo(6, 6);
        cr.lineTo(12, 6);
        fill(WHITE, 1.1);
        line(INK, 1.55, -6, 6, 1, 6);
        line(INK, 1.55, -6, 11, 6, 11);
        cr.restore();
    }
    cr.restore();
    if (p.glow > 0) {
        const edge = width / 2;
        const dx = Math.max(0, edge - 10);
        const dy = Math.max(0, height / 2 - 10);
        const radius = 10 + 3 * p.landed;
        cr.arc(goalX + dx, goalY + dy, radius, 0, Math.PI / 2);
        cr.arc(goalX - dx, goalY + dy, radius, Math.PI / 2, Math.PI);
        cr.arc(goalX - dx, goalY - dy, radius, Math.PI, 1.5 * Math.PI);
        cr.arc(goalX + dx, goalY - dy, radius, 1.5 * Math.PI, 2 * Math.PI);
        cr.closePath();
        cr.setSourceRGBA(...MINT, 0.8 * p.glow);
        cr.setLineWidth(1.6);
        cr.stroke();
        spark(goalX - edge + 9, goalY - 15, 6.5 * p.glow, MINT);
        spark(goalX + edge - 12, goalY + 13, 6 * p.glow, MINT);
        spark(goalX + edge - 3, goalY + 6, 3.8 * p.glow, WHITE);
    }
}

export function deliverNote(card, chip, hasText) {
    const settings = St.Settings.get();
    if (!settings.enable_animations || (St.ReducedMotion &&
        settings.reduced_motion === St.ReducedMotion.REDUCE))
        return null;
    const scale = St.ThemeContext.get_for_stage(global.stage).scale_factor;
    const [left, top] = card.get_transformed_position();
    const [cx, cy] = chip.get_transformed_position();
    const goalX = (cx + chip.width / 2 - left) / scale;
    const goalY = (cy + chip.height / 2 - top - card.height) / scale;
    const target = {goalX, goalY, width: chip.width / scale, height: chip.height / scale};
    const motion = deliveryMotion(card.width / scale, goalX, goalY, hasText);
    const area = new St.DrawingArea({reactive: false, width: card.width,
        height: card.height + 70 * scale});
    area.set_position(left, top);
    Main.uiGroup.add_child(area);
    const timeline = new Clutter.Timeline({actor: area, duration: motion.duration});
    let done = false;
    const stop = () => {
        if (done)
            return;
        done = true;
        timeline.stop();
        chip.opacity = 255;
        area.destroy();
    };
    timeline.connect('new-frame', () => area.queue_repaint());
    timeline.connect('completed', stop);
    area.connect('repaint', canvas => {
        const cr = canvas.get_context();
        const t = timeline.get_progress() * motion.duration;
        const p = motion.pose(t);
        try {
            if (hasText)
                chip.opacity = Math.round(197 + 58 * p.landed);
            cr.scale(scale, scale);
            cr.translate(0, card.height / scale);
            drawDelivery(cr, p, target, hasText && t <= motion.toss);
        } finally {
            cr.$dispose();
        }
    });
    timeline.start();
    return stop;
}
