import Clutter from 'gi://Clutter';
import GLib from 'gi://GLib';
import Pango from 'gi://Pango';
import Shell from 'gi://Shell';
import St from 'gi://St';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';

import {canConfirm, canRestore, compose, label, previewParts} from './voiceClip.js';
import {captureSources, outputDraft, sourceSlots, slotMenu, canPasteSelection} from './voiceSources.js';
import {restoreFile} from './voiceFiles.js';
import {fileSummary} from './fileSummary.js';
import {animationSlot} from './voiceCompanions.js';
import {deliverNote, motionReduced, stageHeight} from './voiceDelivery.js';

const verticalBox = style => new St.BoxLayout({
    orientation: Clutter.Orientation.VERTICAL, style_class: style,
});
const button = (text, style, action) => {
    const btn = new St.Button({style_class: style, can_focus: false, reactive: true,
        track_hover: true, y_align: Clutter.ActorAlign.CENTER});
    const child = new St.Label({text});
    child.clutter_text.ellipsize = Pango.EllipsizeMode.MIDDLE;
    btn.set_child(child);
    btn.connect('clicked', action);
    return btn;
};

export class VoicePreview {
    constructor(bridge, payload, reply, mode = 'insert') {
        this.bridge = bridge;
        this.hold = mode === 'hold';
        this.recall = mode === 'recall';
        [this.draft, this.options, this.history] = payload;
        if (!Array.isArray(this.draft.commands) || !Array.isArray(this.draft.parts) ||
            (!this.draft.commands.length && mode === 'insert') || this.draft.commands.length > 16 ||
            this.draft.parts.length !== this.draft.commands.length + 1 ||
            !Array.isArray(this.history) || this.history.length > 12)
            throw new Error('Invalid dictation');
        this.sources = sourceSlots(this.draft);
        this.selectionRequest = this.sources.includes('selection');
        this.reply = reply;
        this.companion = bridge.picker.selected.id;
        this.deliverySlot = motionReduced() ? -1 : animationSlot(this.draft.commands, this.draft.animated);
        this.target = global.display.get_focus_window();
        this.slot = 0;
        this.index = -1;
        this.timers = new Set();
        this.connections = [];
    }

    _after(ms, callback) {
        const id = GLib.timeout_add(GLib.PRIORITY_DEFAULT, ms, () => {
            this.timers.delete(id);
            try {
                callback();
            } catch {
                this.close(false);
            }
            return GLib.SOURCE_REMOVE;
        });
        this.timers.add(id);
    }

    _watch(obj, signal, callback) {
        this.connections.push([obj, obj.connect(signal, callback)]);
    }

    async show() {
        if (Main.overview.visible)
            return this.close(false);
        if (this.hold && !this.draft.commands.length)
            return this.close(this.bridge.notes.add(this.draft.parts[0], this.companion));
        this._after(90000, () => this.close(false));
        this._watch(Main.overview, 'showing', () => {
            if (this.handoff && !this.submitting)
                this.card?.hide();
            else
                this.close(false);
        });
        this._watch(Main.overview, 'hidden', () => {
            if (this.handoff && !this.submitting) {
                this.card?.show();
                this._updateHandoff();
            }
        });
        this._watch(Main.layoutManager, 'monitors-changed', () => this.close(false));
        this._watch(global.display, 'notify::focus-window', () => {
            const win = global.display.get_focus_window();
            if (this.handoff) {
                this._updateHandoff();
                return;
            }
            if (win && win !== this.target)
                this.close(false);
        });
        if (this.recall) {
            this.values = [];
            return this._open();
        }
        const stopped = this.options.stopped_us;
        const previousFiles = this.options.history_enabled && this.sources.includes('clipboard')
            ? this.bridge.previousFilePaths(stopped) : [];
        this.model = await captureSources(this.draft, this.bridge, this.history, stopped, previousFiles);
        if (!this.reply)
            return;
        this.history = null;
        this.values = this.model.values;
        this.slot = Math.max(0, this.values.indexOf(null));
        this._open();
    }

    _open() {
        this.bridge.picker.buddy.block('preview', true);
        this.area = Main.layoutManager.getWorkAreaForMonitor(global.display.get_current_monitor());
        this.scale = St.ThemeContext.get_for_stage(global.stage).scale_factor;
        this.width = Math.min(700 * this.scale, this.area.width - 32);
        this.card = verticalBox('koe-voice-card');
        this.card.set_width(this.width);
        this.card.reactive = true;
        this.card.can_focus = true;
        Main.uiGroup.add_child(this.card);
        this.card.connect('scroll-event', (_actor, event) => {
            if (this.index < 0)
                return Clutter.EVENT_PROPAGATE;
            const direction = event.get_scroll_direction();
            if (direction === Clutter.ScrollDirection.DOWN || direction === Clutter.ScrollDirection.UP)
                this._key(direction === Clutter.ScrollDirection.DOWN ? Clutter.KEY_Down : Clutter.KEY_Up);
            return Clutter.EVENT_STOP;
        });
        this.card.connect('key-press-event', (_actor, event) => {
            this._key(event.get_key_symbol());
            return Clutter.EVENT_STOP;
        });
        this._render();
        this.grab = Main.pushModal(this.card, {actionMode: Shell.ActionMode.POPUP});
        if (!this.grab)
            return this.close(false);
        this.card.grab_key_focus();
        const slot = this.deliverySlot;
        if (slot >= 0) {
            this._after(24, () => {
                if (this.index < 0 && this.card && this.chips[slot]?.mapped)
                    this.stopDelivery = deliverNote(this.card, this.chips[slot], !!this.values[slot], this.companion);
            });
        }
    }

    _render() {
        this.stopDelivery?.();
        this.stopDelivery = null;
        this.card.destroy_all_children();
        this.chips = [];
        const scroll = new St.ScrollView({overlay_scrollbars: true});
        scroll.set_policy(St.PolicyType.NEVER, St.PolicyType.AUTOMATIC);
        const content = verticalBox('koe-voice-lines');
        scroll.set_child(content);
        this.card.add_child(scroll);
        if (this.model?.files)
            content.add_child(fileSummary(this.model.files, true));
        const available = this.width - 42 * this.scale; // Card padding and borders.
        let row = null;
        let used = 0;
        const append = actor => {
            // Style metrics are valid only for actors already on stage.
            content.add_child(actor);
            const width = Math.min(available, actor.get_preferred_width(-1)[1]);
            content.remove_child(actor);
            if (!row || used + width > available) {
                row = new St.BoxLayout({style_class: 'koe-voice-row'});
                content.add_child(row);
                used = 0;
            }
            row.add_child(actor);
            used += width + 6 * this.scale;
        };
        previewParts(outputDraft(this.draft, this.model)).forEach(({spoken: text, suffix}, i) => {
            const separate = text.endsWith('\n') && (this.sources[i] === 'selection' || !!this.model?.files);
            if (text) {
                const part = new St.Label({text: separate ? text.trimEnd() : text, y_align: Clutter.ActorAlign.CENTER});
                part.clutter_text.line_wrap = true;
                part.clutter_text.line_wrap_mode = Pango.WrapMode.WORD_CHAR;
                part.clutter_text.ellipsize = Pango.EllipsizeMode.NONE;
                part.set_style('max-width: ' + Math.floor(available / this.scale) + 'px;');
                append(part);
            }
            if (i >= this.values.length)
                return;
            if (separate)
                row = null;
            const primary = this.sources[i] === 'selection';
            const value = this.values[i];
            const option = !primary && this.model.options.find(o => o.text === value);
            const prefix = primary && value === this.model.selection ? '选区 · ' :
                option ? option.title + ' · ' : '';
            const caption = value ? prefix + label(value, 40) : primary ? '未获取选区' : '选择文本';
            const chip = button(caption + '  ▾',
                'koe-voice-chip' + (this.slot === i ? ' active' : ''), () => this._pick(i));
            this.chips.push(chip);
            const group = new St.BoxLayout();
            group.add_child(chip);
            let max = available;
            if (suffix) {
                const mark = new St.Label({text: suffix, y_align: Clutter.ActorAlign.CENTER});
                content.add_child(mark);
                max -= mark.get_preferred_width(-1)[1];
                content.remove_child(mark);
                group.add_child(mark);
            }
            chip.set_style('max-width: ' + Math.floor(max / this.scale) + 'px;');
            append(group);
        });
        const selecting = this.index >= 0;
        if (selecting) {
            const selected = this.menu[this.index];
            if (selected.length > 40 || selected.includes('\n')) {
                const details = new St.Label({text: label(selected, 350), style_class: 'koe-voice-hint'});
                details.clutter_text.line_wrap = true;
                details.clutter_text.line_wrap_mode = Pango.WrapMode.WORD_CHAR;
                details.clutter_text.ellipsize = Pango.EllipsizeMode.NONE;
                content.add_child(details);
            }
            const first = Math.max(0, Math.min(this.index - 1, this.menu.length - 4));
            this.menu.slice(first, first + 4).forEach((text, offset) => {
                const n = first + offset;
                const option = this.sources[this.slot] !== 'selection' &&
                    this.model.options.find(o => o.text === text);
                const title = n === this.menu.length - 1 ? '保留口令原文' :
                    (option ? option.title + ' · ' : '') + label(text, 60);
                const entry = button(title, 'koe-voice-item' + (n === this.index ? ' active' : ''),
                    () => this._select(n));
                entry.x_align = Clutter.ActorAlign.FILL;
                content.add_child(entry);
            });
        }
        const maxHeight = Math.floor(this.area.height * 0.54);
        scroll.set_height(Math.min(maxHeight, content.get_preferred_height(available)[1] + 4));
        const footer = new St.BoxLayout({style_class: 'koe-voice-footer'});
        const ready = this.recall || canConfirm(this.values);
        this.paste = !this.hold && this.options.auto_submit && !!this.target && !this.copyFallback &&
            (canRestore(this.bridge.getClipboardFormats()) || !!restoreFile(this.model, this.bridge));
        this.move = this.paste && this.selectionRequest;
        const hint = selecting ? `${this.index + 1} / ${this.menu.length}    ↑ ↓ 选择  ·  Enter 选中` :
            !ready ? this.model.reasons[this.values.indexOf(null)] ?? '请补全未选择的文本' :
            this.hold ? '暂存到灵感纸条  ·  Tab 换一条' :
            this.options.auto_submit && !this.paste ? '无法安全上屏，复制将替换剪贴板' :
            this.move ? '保留原文，切换窗口后再粘贴' :
            this.recall ? '灵感纸条  ·  使用后保留' :
            this.model.files ? (this.model.files.paths.length > 1 ? 'Tab 选路径、文件名或清单' : 'Tab 选路径或文件名') : 'Tab 换一条';
        footer.add_child(new St.Label({text: hint, style_class: 'koe-voice-hint',
            x_expand: true, y_align: Clutter.ActorAlign.CENTER}));
        footer.add_child(button(selecting ? '返回  Esc' : '取消  Esc', 'koe-voice-cancel',
            () => this._key(Clutter.KEY_Escape)));
        if (!selecting && ready && this.move)
            footer.add_child(button('复制', 'koe-voice-cancel', () => this._confirm(true)));
        const action = button(selecting ? '选中' : this.hold ? '暂存  Enter' :
            this.move ? '换窗口  Enter' : this.paste ? '上屏  Enter' : '复制  Enter',
            'koe-voice-ok', () => this._key(Clutter.KEY_Return));
        action.reactive = selecting || ready;
        action.opacity = action.reactive ? 255 : 100;
        footer.add_child(action);
        this.card.add_child(footer);
        const height = this.card.get_preferred_height(this.width)[1];
        const bottom = this.deliverySlot < 0 ? 72 : stageHeight(this.companion) + 2;
        this.card.set_position(Math.round(this.area.x + (this.area.width - this.width) / 2),
            Math.round(this.area.y + (this.options.top ? 50 * this.scale :
                Math.max(0, this.area.height - height - bottom * this.scale))));
    }

    _pick(slot) {
        if (this.recall)
            return;
        this.slot = slot;
        this.menu = slotMenu(this.draft, this.model, slot);
        this.index = Math.max(0, this.menu.indexOf(this.values[slot]));
        this._render();
    }

    _select(n) {
        this.values[this.slot] = this.menu[n];
        const missing = this.values.indexOf(null);
        this.slot = missing < 0 ? (this.slot + 1) % this.values.length : missing;
        this.index = -1;
        this._render();
    }

    _key(key) {
        if (key === Clutter.KEY_Escape) {
            if (this.index < 0)
                return this.close(false);
            this.index = -1;
            this._render();
        } else if (key === Clutter.KEY_Tab) {
            this._pick(this.index < 0 ? this.slot : (this.slot + 1) % this.values.length);
        } else if (key === Clutter.KEY_Up || key === Clutter.KEY_Down) {
            if (this.index < 0)
                return this._pick(this.slot);
            const count = this.menu.length;
            this.index = (this.index + count + (key === Clutter.KEY_Down ? 1 : -1)) % count;
            this._render();
        } else if (key === Clutter.KEY_Return || key === Clutter.KEY_KP_Enter) {
            if (this.index >= 0)
                this._select(this.index);
            else if (this.recall || canConfirm(this.values))
                this._confirm();
            else
                this._pick(this.values.indexOf(null));
        }
    }

    _dismiss() {
        this.stopDelivery?.();
        this.stopDelivery = null;
        if (this.grab)
            Main.popModal(this.grab);
        this.grab = null;
        this.card?.destroy();
        this.card = null;
    }

    _confirm(copyOnly = false) {
        if (this.submitting || this.handoff || !this.reply)
            return;
        const text = this.recall ? this.draft.parts[0] : compose(outputDraft(this.draft, this.model), this.values);
        if (this.hold)
            return this.close(this.bridge.notes.add(text, this.companion));
        if (this.move && !copyOnly)
            return this._chooseWindow(text);
        this._submit(text, this.target, !copyOnly && this.paste);
    }

    // Release the modal grab for Alt+Tab. Focusing another app only changes
    // the button label. Pasting always requires an explicit click there.
    _chooseWindow(text) {
        this.handoff = true;
        this._dismiss();
        const bar = new St.BoxLayout({style_class: 'koe-voice-card koe-voice-transfer', reactive: true});
        this.card = bar;
        this.destination = button('', 'koe-voice-ok', () => {
            const target = global.display.get_focus_window();
            if (target && target === this.destinationWindow && this._allowed(target))
                this._submit(text, target, true);
            else
                this._updateHandoff();
        });
        bar.add_child(this.destination);
        bar.add_child(button('复制', 'koe-voice-cancel', () => this._submit(text, this.target, false)));
        bar.add_child(button('取消', 'koe-voice-cancel', () => this.close(false)));
        Main.layoutManager.addChrome(bar, {affectsStruts: false, trackFullscreen: true});
        this._updateHandoff();
    }

    _allowed(win) {
        return !Main.overview.visible && canPasteSelection(this.target, win, this.bridge.isTerminal(win),
            this.bridge.getClipboardFormats(), !!restoreFile(this.model, this.bridge));
    }

    _updateHandoff() {
        if (!this.card || !this.destination || this.submitting)
            return;
        const win = global.display.get_focus_window();
        const ready = this._allowed(win);
        this.destinationWindow = ready ? win : null;
        const name = ready ? Shell.WindowTracker.get_default().get_window_app(win)?.get_name() : null;
        const caption = ready ? '粘贴到 ' + label(name || '当前窗口', 20) :
            !win || win === this.target ? '请先切到目标窗口' :
            this.bridge.isTerminal(win) ? '终端请手动粘贴' : '剪贴板无法还原，请手动复制';
        this.destination.get_child().text = caption;
        this.destination.reactive = ready;
        this.destination.opacity = ready ? 255 : 160;
        const width = this.card.get_preferred_width(-1)[1];
        this.card.set_position(Math.round(this.area.x + (this.area.width - width) / 2),
            this.area.y + 14 * this.scale);
    }

    _submit(text, target, paste) {
        if (!this.reply || this.submitting)
            return;
        this.submitting = true;
        this._dismiss();
        this._after(45, () => {
            if (paste && (!target || global.display.get_focus_window() !== target))
                return this.close(false);
            if (this.handoff && paste && !this._allowed(target))
                return this.close(false);
            this.bridge.commitVoiceText(text, target, paste)
                .catch(() => false)
                .then(ok => {
                    if (!this.reply)
                        return;
                    if (ok || !paste || this.handoff || global.display.get_focus_window() !== target)
                        return this.close(ok);
                    // Changing to copy-only requires a new, explicit confirmation.
                    this.copyFallback = true;
                    this.submitting = false;
                    this._open();
                }).catch(() => this.close(false));
        });
    }

    close(accepted) {
        if (!this.reply)
            return;
        const reply = this.reply;
        this.reply = null;
        this._dismiss();
        this.bridge.picker.buddy.block('preview', false);
        for (const [obj, id] of this.connections)
            obj.disconnect(id);
        this.connections = [];
        for (const id of this.timers)
            GLib.Source.remove(id);
        this.timers.clear();
        reply(accepted);
    }
}
