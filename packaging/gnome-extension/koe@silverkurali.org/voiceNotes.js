import Clutter from 'gi://Clutter';
import Pango from 'gi://Pango';
import St from 'gi://St';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';

import {NativeNote} from './voiceNativeNote.js';
import {NoteDeck, label} from './voiceClip.js';
import {motionReduced, portrait} from './voiceDelivery.js';

const CENTER = Clutter.ActorAlign.CENTER;

function action(text, style, clicked) {
    const button = new St.Button({label: text, style_class: style,
        reactive: true, track_hover: true, y_align: CENTER});
    button.connect('clicked', clicked);
    return button;
}

// One non-modal card for all held thoughts. Only its header is a drag handle.
// The stack stays in the extension. A private GTK client displays the current
// note for drag-and-drop. Keep a Shell fallback if no native surface maps.
export class VoiceNotes {
    constructor(recall, buddy) {
        this._buddy = buddy;
        this._recall = recall;
        this.deck = new NoteDeck();
    }

    add(text, companion) {
        if (!this.deck.add(text)) {
            Main.notify('Koe · 纸条未保存', this.deck.count >= 5
                ? '已有 5 张纸条，请先移除一张。'
                : '内容可能敏感、为空或超过 4096 字。');
            return false;
        }
        this.companion = companion;
        this._show(true);
        return true;
    }

    _create() {
        const card = new St.BoxLayout({orientation: Clutter.Orientation.VERTICAL,
            style_class: 'koe-note', reactive: true});
        this.card = card;
        Main.layoutManager.addChrome(card, {trackFullscreen: true, affectsStruts: false});
        this._screenId = Main.layoutManager.connect('monitors-changed', () => {
            this._position = null;
            this._show(false);
        });
        this._overviewId = Main.overview.connect('showing', () => this.card.hide());
        this._desktopId = Main.overview.connect('hidden', () => this.card.show());
    }

    _move(x, y) {
        const area = Main.layoutManager.getWorkAreaForMonitor(Main.layoutManager.primaryIndex);
        const card = this.card;
        const px = Math.max(area.x, Math.min(area.x + area.width - card.width, x));
        const py = Math.max(area.y, Math.min(area.y + area.height - card.height, y));
        this._position = [Math.round(px), Math.round(py)];
        card.set_position(...this._position);
        this._buddy.noteMoved(card);
    }

    _draggable(handle) {
        let offset = null;
        handle.connect('button-press-event', (_actor, event) => {
            if (event.get_button() !== 1)
                return Clutter.EVENT_PROPAGATE;
            const [x, y] = event.get_coords();
            offset = [x - this.card.x, y - this.card.y];
            return Clutter.EVENT_STOP;
        });
        handle.connect('button-release-event', () => {
            offset = null;
            return Clutter.EVENT_STOP;
        });
        handle.connect('motion-event', (_actor, event) => {
            if (!offset || !(event.get_state() & Clutter.ModifierType.BUTTON1_MASK))
                return Clutter.EVENT_PROPAGATE;
            const [x, y] = event.get_coords();
            this._move(x - offset[0], y - offset[1]);
            return Clutter.EVENT_STOP;
        });
    }

    _nativeEvent(action, area) {
        const deck = this.deck;
        switch (action) {
        case 'ready':
        case 'shown':
            this._buddy.hold(area, this.companion);
            break;
        case 'moved':
            this._buddy.noteMoved(area);
            break;
        case 'pet':
            this._buddy.pet(area, this.companion);
            break;
        case 'use':
            this._recall(deck.current);
            break;
        case 'remove':
            deck.remove();
            this._show(false);
            break;
        case 'cycle':
            deck.cycle();
            this._show(false);
            break;
        case 'join':
            if (deck.join())
                this._show(true);
            else
                Main.notify('Koe · 合并未完成', '请留一张空位，并检查内容和长度。原纸条已保留。');
            break;
        }
    }

    _show(animate) {
        if (!this.deck.count)
            return this.clear();
        if (this.card)
            return this._showFallback(animate);
        try {
            if (!this._native) {
                this._native = new NativeNote((action, area) => this._nativeEvent(action, area), () => {
                    this._native = null;
                    this._showFallback(true);
                });
                this._native.start();
            }
            if (!animate)
                this._buddy.forgetNote();
            this._native.update(this.deck, this.companion, animate);
        } catch {
            this._native?.close();
            this._native = null;
            this._showFallback(animate);
        }
    }

    _showFallback(animate) {
        const deck = this.deck;
        if (!deck.count)
            return this.clear();
        if (!this.card)
            this._create();
        const card = this.card;
        card.remove_all_transitions();
        card.destroy_all_children();
        card.set_height(-1);
        const scale = St.ThemeContext.get_for_stage(global.stage).scale_factor;
        const area = Main.layoutManager.getWorkAreaForMonitor(Main.layoutManager.primaryIndex);
        card.set_width(Math.min(304 * scale, area.width - 24));
        const header = new St.BoxLayout({style_class: 'koe-note-row'});
        const handle = new St.BoxLayout({style_class: 'koe-note-row', reactive: true, x_expand: true});
        const avatar = new St.Button({child: portrait(this.companion, scale),
            reactive: true, y_align: CENTER, accessible_name: '和搭档打招呼'});
        avatar.connect('clicked', () => this._buddy.pet(card, this.companion));
        header.add_child(avatar);
        handle.add_child(new St.Label({text: '灵感纸条', y_align: CENTER, style_class: 'koe-note-title'}));
        this._draggable(handle);
        header.add_child(handle);
        if (deck.count > 1) {
            const cycle = action('‹  ' + (deck.index + 1) + ' / ' + deck.count, 'koe-note-action', () => {
                deck.cycle();
                this._show(false);
            });
            cycle.accessible_name = '切换到上一张纸条';
            header.add_child(cycle);
        }
        const close = action('×', 'koe-note-action koe-note-close', () => {
            deck.remove();
            this._show(false);
        });
        close.accessible_name = '删除这张纸条';
        header.add_child(close);
        card.add_child(header);

        const lines = deck.current.split('\n', 3);
        const text = lines.length < 3 && deck.current.length <= 54 ? deck.current : label(deck.current, 54);
        const body = new St.Label({text, style_class: 'koe-note-text'});
        body.clutter_text.line_wrap = true;
        body.clutter_text.line_wrap_mode = Pango.WrapMode.WORD_CHAR;
        body.clutter_text.ellipsize = Pango.EllipsizeMode.NONE;
        card.add_child(body);
        const footer = new St.BoxLayout({style_class: 'koe-note-row'});
        if (deck.count > 1) {
            footer.add_child(action('合并上一张', 'koe-note-action', () => {
                if (deck.join())
                    this._show(true);
                else
                    Main.notify('Koe · 合并未完成', '请留一张空位，并检查内容和长度。原纸条已保留。');
            }));
        } else {
            footer.add_child(new St.Label({text: '仅本次会话', style_class: 'koe-note-hint', y_align: CENTER}));
        }
        footer.add_child(new St.Widget({x_expand: true}));
        footer.add_child(action('使用纸条', 'koe-note-use', () => this._recall(deck.current)));
        card.add_child(footer);
        card.set_height(card.get_preferred_height(card.width)[1]);
        this._move(...(this._position ?? [area.x + area.width - card.width - 24 * scale, area.y + 24 * scale]));
        if (animate)
            this._buddy.hold(card, this.companion);
        else
            this._buddy.forgetNote();
        const slide = animate && !motionReduced();
        card.translation_x = slide ? 24 * scale : 0;
        card.opacity = slide ? 0 : 255;
        if (slide)
            card.ease({opacity: 255, translation_x: 0, mode: Clutter.AnimationMode.EASE_OUT_CUBIC, duration: 280});
    }

    clear() {
        this._buddy.forgetNote();
        this.deck.clear();
        this._native?.close();
        this._native = null;
        if (!this.card)
            return;
        Main.layoutManager.disconnect(this._screenId);
        Main.overview.disconnect(this._overviewId);
        Main.overview.disconnect(this._desktopId);
        Main.layoutManager.removeChrome(this.card);
        this.card.destroy();
        this.card = null;
        this._position = null;
    }
}
