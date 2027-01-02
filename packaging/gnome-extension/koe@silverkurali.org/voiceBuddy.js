import Clutter from 'gi://Clutter';
import GLib from 'gi://GLib';
import St from 'gi://St';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import * as PopupMenu from 'resource:///org/gnome/shell/ui/popupMenu.js';

import {drawCat} from './voiceCat.js';
import {drawReactionFX, reactions, reactionSprite} from './voiceActors.js';
import {loadSheet, motionReduced} from './voiceDelivery.js';
import {reactionDuration, reactionPose, TapSequence, voiceReaction} from './voiceReactions.js';

const PIN = 'koe-desktop-buddy';
const now = () => GLib.get_monotonic_time() / 1000;

// A single actor per Shell instance. Only an explicitly parked buddy catches
// clicks. The live capsule, paper animation and all decorative art pass through.
export class VoiceBuddy {
    constructor(picker) {
        this.picker = picker;
        this._taps = new TapSequence();
        this._blocked = new Set();
        this._pinned = global.get_persistent_state('b', PIN)?.deepUnpack() ?? false;
        this.item = new PopupMenu.PopupSwitchMenuItem('桌面待机', this._pinned);
        this.item.connect('toggled', (_item, enabled) => {
            this._pinned = enabled;
            global.set_persistent_state(PIN, new GLib.Variant('b', enabled));
            this._cancelAction();
            this._sync();
        });
        this._watch = [];
        const watch = (obj, signal, fn) => this._watch.push([obj, obj.connect(signal, fn)]);
        watch(Main.overview, 'showing', () => this.block('overview', true));
        watch(Main.overview, 'hidden', () => this.block('overview', false));
        if (Main.overview.visible)
            this._blocked.add('overview');
        watch(Main.layoutManager, 'monitors-changed', () => {
            this._cancelAction();
            this._drop();
            this._sync();
        });
        const settings = St.Settings.get();
        const refresh = () => this._sync(true);
        watch(settings, 'notify::enable-animations', refresh);
        if (St.ReducedMotion)
            watch(settings, 'notify::reduced-motion', refresh);
        this._sync();
    }

    block(reason, blocked) {
        if (blocked) {
            this._blocked.add(reason);
            this._cancelAction();
        } else {
            this._blocked.delete(reason);
        }
        this._sync();
    }

    voice(snapshot, correcting) {
        const mode = voiceReaction(snapshot, correcting);
        const top = snapshot?.capsulePosition === 'top-center';
        if (this._speech === mode && this._top === top)
            return;
        if (mode)
            this._cancelAction();
        this._speech = mode;
        this._top = top;
        this._sync();
    }

    finishRewind() {
        if (this._speech === 'rewind') {
            this._speech = 'listen';
            this._sync();
        }
    }

    _cancelAction() {
        if (this._end)
            GLib.Source.remove(this._end);
        this._end = 0;
        this._action = null;
        this._note = null;
        this._noteId = null;
        this._taps.reset();
    }

    // Store only the card's screen rectangle. No transcript enters this actor.
    noteMoved(card) {
        if (!this._note)
            return;
        this._note = {x: card.x, y: card.y, width: card.width, height: card.height};
        this._place();
    }

    forgetNote() {
        if (!this._note)
            return;
        this._cancelAction();
        this._sync();
    }

    hold(card, id) {
        this._cancelAction();
        // The note can arrive before the service's final idle notification.
        if (this._speech === 'think')
            this._speech = null;
        this._noteId = id;
        this._note = {};
        this.noteMoved(card);
        this._play('carry');
    }

    pet(card = null, id = null) {
        if (this._speech || this._blocked.size)
            return;
        if (card) {
            this._noteId = id;
            this._note = {};
            this.noteMoved(card);
        }
        this._play(this._taps.press(now()));
    }

    _play(action) {
        if (this._end)
            GLib.Source.remove(this._end);
        this._action = action;
        this._sync(true);
        this._end = GLib.timeout_add(GLib.PRIORITY_DEFAULT, reactionDuration[action], () => {
            this._end = 0;
            this._cancelAction();
            this._sync();
            return GLib.SOURCE_REMOVE;
        });
    }

    _create(id, scale) {
        this._id = id;
        this._scale = scale;
        const size = 152 * scale;
        this._size = size;
        const actor = new St.Widget({width: size, height: size, reactive: false});
        this._actor = actor;
        this._body = new St.Widget({width: size, height: size, reactive: false});
        this._body.set_pivot_point(.5, .5);
        actor.add_child(this._body);
        if (id !== 'cat') {
            this._sprite = loadSheet(id, -1, reactions, '-actions');
            this._body.add_child(this._sprite);
        }
        this._ink = new St.DrawingArea({width: size, height: size, reactive: false});
        actor.add_child(this._ink);
        this._ink.connect('repaint', area => {
            const cr = area.get_context();
            try {
                const p = this._pose;
                if (!p)
                    return;
                cr.scale(size / 200, size / 200);
                if (id === 'cat') {
                    cr.save();
                    cr.translate(p.x, p.y);
                    cr.rotate(p.angle * Math.PI / 180);
                    cr.scale(2.05, 2.05);
                    cr.translate(-50, -32);
                    drawCat(cr, p.cat, {goalY: -35}, !!p.cat.note);
                    cr.restore();
                }
                drawReactionFX(cr, p);
            } finally {
                cr.$dispose();
            }
        });
        const hit = new St.Button({x: size * .16, y: size * .12,
            width: size * .68, height: size * .76, reactive: false,
            can_focus: false, accessible_name: '和' + this.picker.selected.name + '打招呼'});
        this._hit = hit;
        actor.add_child(hit);
        hit.connect('clicked', () => this.pet());
        Main.layoutManager.addChrome(actor, {trackFullscreen: true, affectsStruts: false});
    }

    _place() {
        if (!this._actor)
            return;
        const area = Main.layoutManager.getWorkAreaForMonitor(Main.layoutManager.primaryIndex);
        const n = this._note;
        const size = this._size;
        const scale = this._scale;
        let x = area.x + area.width - size - 18 * scale;
        let y = area.y + area.height - size - 12 * scale;
        if (this._speech) {
            x = area.x + (area.width - size) / 2;
            y = this._top ? area.y + 106 * scale : area.y + area.height - size - 106 * scale;
        } else if (n) {
            x = n.x - area.x >= size ? n.x - size + 9 * scale : n.x + n.width - 9 * scale;
            y = n.y + n.height - size;
        }
        const px = Math.max(area.x, Math.min(x, area.x + area.width - size));
        const py = Math.max(area.y, Math.min(y, area.y + area.height - size));
        this._actor.set_position(Math.round(px), Math.round(py));
    }

    _draw(ms) {
        const p = reactionPose(this._id, this._mode, ms);
        this._pose = p;
        if (this._sprite) {
            const frame = reactionSprite(p);
            const z = this._size / 200;
            this._sprite.set_clip(...frame.clip);
            this._sprite.set_position(frame.left * z, frame.top * z);
            this._sprite.set_scale(frame.scaleX * z, frame.scaleY * z);
            this._body.rotation_angle_z = p.angle;
        }
        this._ink.queue_repaint();
    }

    _sync(force = false) {
        const mode = this._speech || this._action || (this._pinned ? 'idle' : null);
        const scale = St.ThemeContext.get_for_stage(global.stage).scale_factor;
        const id = this._noteId ?? this.picker.selected.id;
        if (this._blocked.size || !Main.layoutManager.primaryMonitor)
            return this._drop();
        if (!mode) {
            if (!this._actor || motionReduced())
                return this._drop();
            if (!this._leaving) {
                this._leaving = true;
                this._hit.reactive = false;
                this._actor.ease({opacity: 0, translation_y: 10 * scale, duration: 160,
                    mode: Clutter.AnimationMode.EASE_IN_QUAD, onComplete: () => this._drop()});
            }
            return;
        }
        if (this._id !== id || this._scale !== scale)
            this._drop();
        const fresh = !this._actor;
        if (fresh)
            this._create(id, scale);
        this._hit.reactive = !!this._pinned && !this._speech && !this._note;
        const dock = this._speech ? 'capsule' : this._note ? 'note' : 'desktop';
        const moved = this._dock !== dock;
        this._dock = dock;
        this._place();
        if (mode === this._mode && !force && !moved && !this._leaving)
            return;
        this._leaving = false;
        this._mode = mode;
        if (this._tick)
            GLib.Source.remove(this._tick);
        this._tick = 0;
        const start = now();
        const still = motionReduced();
        this._actor.remove_all_transitions();
        this._actor.opacity = 255;
        this._actor.translation_y = 0;
        this._actor.translation_x = 0;
        if (still) {
            this._draw(mode === 'carry' ? 800 : 500);
            return;
        }
        if (fresh || moved || mode === 'carry') {
            this._actor.opacity = 0;
            this._actor.translation_y = 12 * scale;
            this._actor.translation_x = mode === 'carry' ? -56 * scale : 0;
            this._actor.ease({opacity: 255, translation_y: 0, translation_x: 0,
                duration: mode === 'carry' ? 480 : 185, mode: Clutter.AnimationMode.EASE_OUT_CUBIC});
        }
        this._draw(0);
        this._tick = GLib.timeout_add(GLib.PRIORITY_DEFAULT, mode === 'idle' ? 100 : 33, () => {
            if (this._actor.mapped)
                this._draw(now() - start);
            return GLib.SOURCE_CONTINUE;
        });
    }

    _drop() {
        this._leaving = false;
        if (this._tick)
            GLib.Source.remove(this._tick);
        this._tick = 0;
        if (this._actor) {
            Main.layoutManager.removeChrome(this._actor);
            this._actor.destroy();
        }
        this._actor = this._body = this._ink = this._hit = this._sprite = null;
        this._mode = this._id = null;
    }

    destroy() {
        this._cancelAction();
        this._drop();
        for (const [obj, id] of this._watch)
            obj.disconnect(id);
        this._watch = [];
    }
}
