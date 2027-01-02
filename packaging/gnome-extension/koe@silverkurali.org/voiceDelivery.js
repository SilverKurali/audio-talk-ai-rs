import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import St from 'gi://St';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import * as PopupMenu from 'resource:///org/gnome/shell/ui/popupMenu.js';

import {companions, companionFor, selectableCompanion, companionMotion, companionSheet} from './voiceCompanions.js';
import {drawCat, drawLanding} from './voiceCat.js';
import {drawEffects, sheets, spritePose} from './voiceActors.js';

const PREFERENCE = 'koe-voice-companion';
export const stageHeight = id => id === 'cat' ? 70 : 174;

let reduced = false;
export const motionReduced = () => reduced;

// Shell 50 has the desktop preference but doesn't expose it through St yet.
// The extension owns the signals. Drawing code only needs the cached flag.
export function watchMotion(onChange) {
    const st = St.Settings.get();
    const schema = St.ReducedMotion ? null :
        Gio.SettingsSchemaSource.get_default()?.lookup('org.gnome.desktop.a11y.interface', true);
    const a11y = schema?.has_key('reduced-motion') ? new Gio.Settings({settings_schema: schema}) : null;
    const read = () => !st.enable_animations || (St.ReducedMotion
        ? st.reduced_motion === St.ReducedMotion.REDUCE
        : a11y?.get_string('reduced-motion') === 'reduce');
    const sync = () => {
        const next = read();
        if (next === reduced)
            return;
        reduced = next;
        onChange();
    };
    const animationsId = st.connect('notify::enable-animations', sync);
    const motionId = St.ReducedMotion
        ? st.connect('notify::reduced-motion', sync)
        : a11y?.connect('changed::reduced-motion', sync);
    reduced = read();
    return () => {
        st.disconnect(animationsId);
        if (motionId)
            (a11y ?? st).disconnect(motionId);
        reduced = false;
    };
}

// Decode off the Shell thread. Only the selected actor needs the full sheet.
export function loadSheet(id, limit = -1, source = sheets, suffix = '') {
    const directory = Gio.File.new_for_uri(import.meta.url).get_parent().get_child('companions');
    const file = companionSheet(directory, id, suffix);
    const sprite = St.TextureCache.get_default().load_file_async(file, limit, limit, 1, 1);
    sprite.reactive = false;
    const [width, height] = source[id].size;
    const ratio = limit < 0 ? 1 : limit / Math.max(width, height);
    sprite.set_size(width * ratio, height * ratio);
    sprite.set_content_scaling_filters(Clutter.ScalingFilter.TRILINEAR, Clutter.ScalingFilter.LINEAR);
    sprite.set_pivot_point(0, 0);
    return sprite;
}

function mountSprite(layer, id, scale, offset) {
    const sprite = loadSheet(id);
    const stage = new St.Widget({reactive: false, clip_to_allocation: true,
        width: layer.width, height: stageHeight(id) * scale, y: offset});
    layer.add_child(stage);
    stage.add_child(sprite);
    return p => {
        const frame = spritePose(p);
        sprite.set_clip(...frame.clip);
        sprite.set_scale(scale * frame.scaleX, scale * frame.scaleY);
        sprite.set_position(frame.left * scale, frame.top * scale);
        stage.opacity = Math.round(p.visible * 255);
    };
}

// Only load headshots once the submenu actually opens. Reuse the same
// texture coordinates as the animation instead of packaging extra icons.
export function portrait(id, scale) {
    const size = 34 * scale;
    const icon = new St.Widget({reactive: false, width: size, height: size,
        clip_to_allocation: true, y_align: Clutter.ActorAlign.CENTER});
    if (id === 'cat') {
        const file = Gio.File.new_for_uri(import.meta.url).get_parent()
            .get_child('companions').get_child('koe.png');
        const avatar = St.TextureCache.get_default().load_file_async(file, size, size, 1, 1);
        avatar.set_size(size, size);
        icon.add_child(avatar);
    } else {
        const limit = Math.ceil(270 * scale);
        const sprite = loadSheet(id, limit);
        const ratio = limit / Math.max(...sheets[id].size);
        const frame = spritePose({id, frame: 0, x: 45, y: 73, dir: 1});
        const zoom = size / 90;
        sprite.set_clip(...frame.clip.map(value => value * ratio));
        sprite.set_scale(zoom * frame.scaleX / ratio, zoom * frame.scaleY / ratio);
        sprite.set_position(frame.left * zoom, frame.top * zoom);
        icon.add_child(sprite);
    }
    return icon;
}

export function deliverNote(card, chip, hasText, id, demo = false) {
    const still = motionReduced();
    if (still && !demo)
        return null;
    const scale = St.ThemeContext.get_for_stage(global.stage).scale_factor;
    const [left, top] = card.get_transformed_position();
    const [cx, cy] = chip.get_transformed_position();
    const goalX = (cx + chip.width / 2 - left) / scale;
    const goalY = (cy + chip.height / 2 - top - card.height) / scale;
    if (goalY < -card.height / scale || goalY > 0 || card.width < 150 * scale)
        return null;
    const target = {goalX, goalY, width: chip.width / scale, height: chip.height / scale};
    const motion = companionMotion(id, card.width / scale, goalX, goalY, hasText);
    const layer = new St.Widget({reactive: false, width: card.width,
        height: card.height + stageHeight(id) * scale});
    layer.set_position(left, top);
    const move = id === 'cat' ? null : mountSprite(layer, id, scale, card.height);
    const area = new St.DrawingArea({reactive: false, width: layer.width, height: layer.height});
    layer.add_child(area);
    Main.uiGroup.add_child(layer);
    const timeline = still ? null : new Clutter.Timeline({actor: layer, duration: motion.duration});
    let done = false;
    const stop = () => {
        if (done)
            return;
        done = true;
        timeline?.stop();
        chip.opacity = 255;
        layer.destroy();
    };
    let t, p;
    const update = () => {
        if (!still && motionReduced())
            return stop();
        t = still ? motion.land + 220 : timeline.get_progress() * motion.duration;
        p = motion.pose(t);
        move?.(p);
        if (hasText)
            chip.opacity = Math.round(197 + 58 * p.landed);
        area.queue_repaint();
    };
    timeline?.connect('new-frame', update);
    timeline?.connect('completed', stop);
    area.connect('repaint', canvas => {
        const cr = canvas.get_context();
        try {
            cr.scale(scale, scale);
            cr.translate(0, card.height / scale);
            if (id === 'cat')
                drawCat(cr, p, target, hasText && t <= motion.toss);
            else
                drawEffects(cr, p);
            drawLanding(cr, p, target);
        } finally {
            cr.$dispose();
        }
    });
    update();
    timeline?.start();
    return stop;
}

// A local Shell preference only. The sample uses a fixed filename, owns no
// keyboard grab, and never passes through dictation or clipboard handling.
export class CompanionPicker {
    constructor() {
        this.selected = companionFor(global.get_persistent_state('s', PREFERENCE)?.deepUnpack());
        this.item = new PopupMenu.PopupSubMenuMenuItem('语音搭档');
        this.rows = companions.map(c => {
            const row = new PopupMenu.PopupMenuItem(c.name + '   ·   ' + c.action);
            // Keep all six choices visible on a standard 800px desktop.
            row.set_style('padding-top: 4px; padding-bottom: 4px;');
            this.item.menu.addMenuItem(row);
            row.connect('activate', () => this.select(c.id));
            return row;
        });
        this.item.menu.connect('open-state-changed', (_menu, open) => {
            if (!open)
                return;
            const scale = St.ThemeContext.get_for_stage(global.stage).scale_factor;
            if (scale === this._portraitScale)
                return;
            this._portraitScale = scale;
            this._portraits?.forEach(icon => icon.destroy());
            this._portraits = this.rows.map((row, i) => {
                const icon = portrait(companions[i].id, scale);
                row.insert_child_below(icon, row.label);
                return icon;
            });
        });
        this._sync();
    }

    select(id) {
        const choice = selectableCompanion(id);
        if (!choice)
            return false;
        this.dismiss();
        if (choice !== this.selected) {
            this.selected = choice;
            this._sync();
            global.set_persistent_state(PREFERENCE, new GLib.Variant('s', id));
            this.onSelected?.(id);
        }
        this._demo(choice);
        return true;
    }

    _sync() {
        this.item.label.text = '语音搭档   ·   ' + this.selected.name;
        this.rows.forEach((row, i) => row.setOrnament(companions[i] === this.selected
            ? PopupMenu.Ornament.DOT : PopupMenu.Ornament.NONE));
    }

    _demo({id, name, action}) {
        if (Main.overview.visible)
            return;
        this.buddy.block('demo', true);
        const scale = St.ThemeContext.get_for_stage(global.stage).scale_factor;
        const work = Main.layoutManager.getWorkAreaForMonitor(global.display.get_current_monitor());
        const card = new St.BoxLayout({style_class: 'koe-voice-card', reactive: false});
        card.set_width(Math.min(440 * scale, work.width - 24));
        card.add_child(new St.Label({text: name + '   ·   ' + action, x_expand: true,
            y_align: Clutter.ActorAlign.CENTER}));
        const chip = new St.Label({text: 'HANDOFF.md', style_class: 'koe-voice-chip active'});
        card.add_child(chip);
        Main.uiGroup.add_child(card);
        const height = card.get_preferred_height(card.width)[1];
        card.set_position(Math.round(work.x + (work.width - card.width) / 2),
            Math.round(work.y + work.height - height - (stageHeight(id) + 36) * scale));

        let stop;
        let startId = GLib.timeout_add(GLib.PRIORITY_DEFAULT, 32, () => {
            if (!chip.mapped || !chip.width)
                return GLib.SOURCE_CONTINUE;
            startId = 0;
            stop = deliverNote(card, chip, true, id, true);
            return GLib.SOURCE_REMOVE;
        });
        const motion = companionMotion(id, card.width / scale, card.width / scale - 85, -35, true);
        let endId = GLib.timeout_add(GLib.PRIORITY_DEFAULT, motion.duration + 260, () => {
            endId = 0;
            this.dismiss();
            return GLib.SOURCE_REMOVE;
        });
        const monitor = Main.layoutManager.connect('monitors-changed', () => this.dismiss());
        const overview = Main.overview.connect('showing', () => this.dismiss());
        this._cleanup = () => {
            if (startId)
                GLib.Source.remove(startId);
            if (endId)
                GLib.Source.remove(endId);
            Main.layoutManager.disconnect(monitor);
            Main.overview.disconnect(overview);
            stop?.();
            card.destroy();
            this.buddy.block('demo', false);
        };
    }

    dismiss() {
        this._cleanup?.();
        this._cleanup = null;
    }
}
