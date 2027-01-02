import Clutter from 'gi://Clutter';
import St from 'gi://St';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';

// Draw only the narrow strip under the sentence. The drawing is never reactive.
export function deliverNote(card, chip, hasText) {
    const settings = St.Settings.get();
    if (!settings.enable_animations || (St.ReducedMotion &&
        settings.reduced_motion === St.ReducedMotion.REDUCE))
        return null;
    const scale = St.ThemeContext.get_for_stage(global.stage).scale_factor;
    const [left, top] = card.get_transformed_position();
    const [cx, cy] = chip.get_transformed_position();
    const bottom = top + card.height;
    const goal = (cx + chip.width / 2 - left) / scale;
    const origin = goal < card.width / scale / 2 ? card.width / scale - 50 : 45;
    const area = new St.DrawingArea({reactive: false, width: card.width,
        height: card.height + 70 * scale});
    area.set_position(left, top);
    Main.uiGroup.add_child(area);
    if (hasText)
        chip.opacity = 158;
    const timeline = new Clutter.Timeline({actor: area, duration: 1050});
    let done = false;
    const stop = () => {
        if (done)
            return;
        done = true;
        timeline.stop();
        chip.opacity = 255;
        area.destroy();
    };
    timeline.connect('new-frame', () => {
        if (hasText)
            chip.opacity = Math.round(158 + 97 * Math.max(0, Math.min(1, (timeline.get_progress() - 0.64) * 8)));
        area.queue_repaint();
    });
    timeline.connect('completed', stop);
    area.connect('repaint', canvas => {
        const cr = canvas.get_context();
        const t = timeline.get_progress();
        const phase = (from, to) => Math.max(0, Math.min(1, (t - from) / (to - from)));
        const run = phase(0.13, 0.56);
        const step = Math.sin(run * Math.PI * 6);
        const travel = run * run * (3 - 2 * run);
        const x = origin + (goal - origin) * travel;
        const y = card.height / scale + 31 - Math.abs(step) * 4;
        const release = phase(0.56, 0.76);
        const ink = [0.10, 0.16, 0.22];
        const fur = [1, 0.965, 0.90];
        const mint = [0.50, 0.91, 0.78];
        const rose = [1, 0.57, 0.56];
        const fill = (color, stroke = true) => {
            cr.setSourceRGB(...color);
            cr.fillPreserve();
            if (stroke) {
                cr.setSourceRGB(...ink);
                cr.setLineWidth(1.7);
                cr.stroke();
            } else {
                cr.newPath();
            }
        };
        const oval = (a, b, w, h, color, stroke = true) => {
            cr.save();
            cr.translate(a, b);
            cr.scale(w, h);
            cr.arc(0, 0, 1, 0, Math.PI * 2);
            cr.restore();
            fill(color, stroke);
        };
        const polygon = (points, color) => {
            cr.moveTo(...points[0]);
            for (const point of points.slice(1))
                cr.lineTo(...point);
            cr.closePath();
            fill(color);
        };
        try {
            cr.scale(scale, scale);
            cr.save();
            cr.translate(x, y);
            const size = Math.max(0.001, 1 - phase(0.83, 1));
            cr.scale(origin > goal ? -size : size, size);
            cr.rectangle(-48, -31, 96, 12 + phase(0.07, 0.19) * 54);
            cr.clip();
            // Hooked tail, alternating paws, pointed ears, and a mint scarf.
            cr.moveTo(-13, 10);
            cr.curveTo(-38, 16, -40, -15 + step * 5, -29, -8);
            cr.curveTo(-24, -5, -35, 6, -12, 3);
            fill(fur);
            oval(-4, 9, 17, 12, fur);
            for (const side of [-1, 1]) {
                const shrug = hasText ? 0 : Math.sin(release * Math.PI / 2);
                oval(side * (10 + 10 * shrug), 18 + side * step * 3 - 12 * shrug, 5, 4, fur);
            }
            oval(3, 6, 13, 5, mint);
            polygon([[-15, -10], [-13, -27], [0, -17]], fur);
            polygon([[5, -17], [19, -27], [20, -9]], fur);
            polygon([[-12, -15], [-11, -22], [-5, -16]], rose);
            polygon([[11, -16], [17, -22], [18, -13]], rose);
            oval(3, -7, 20, 15, fur);
            for (const side of [-1, 1]) {
                oval(4 + 8 * side, -8, 2, t > 0.73 && t < 0.81 ? 0.65 : 3.1, ink, false);
                oval(4 + 13 * side, -3, 2.6, 1.5, rose, false);
            }
            oval(5, -3, 1.7, 1.1, ink, false);
            cr.restore();
            if (hasText && release < 1) {
                cr.translate(x + (origin > goal ? -5 : 5),
                    y + (cy + chip.height / 2 - bottom) / scale * release - 28 * release);
                cr.rotate(0.22 * (1 - release) * (1 + step));
                polygon([[-10, -2], [5, -2], [10, 3], [10, 13], [-10, 13]], mint);
                for (const offset of [3, 7]) {
                    cr.rectangle(-6, offset, offset === 3 ? 9 : 12, 1.5);
                    fill(ink, false);
                }
            }
        } finally {
            cr.$dispose();
        }
    });
    timeline.start();
    return stop;
}
