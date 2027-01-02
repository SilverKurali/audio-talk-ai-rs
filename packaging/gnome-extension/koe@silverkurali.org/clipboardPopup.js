import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Graphene from 'gi://Graphene';
import Mtk from 'gi://Mtk';
import Pango from 'gi://Pango';
import Shell from 'gi://Shell';
import St from 'gi://St';

import * as IBusManager from 'resource:///org/gnome/shell/misc/ibusManager.js';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';

import {fileSummary} from './fileSummary.js';

import {label as shortLabel, previewKind} from './voiceClip.js';

const TYPE_ICONS = {
    url: 'web-browser-symbolic',
    path: 'folder-symbolic',
    code: 'utilities-terminal-symbolic',
    log: 'dialog-warning-symbolic',
    text: 'text-x-generic-symbolic',
};

const PIN_OUTLINE_SVG =
    '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" width="64" height="64" ' +
    'fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round">' +
    '<path d="M9.8 2.2 L13.8 6.2 L12.6 7.4 L11.4 6.6 L8.6 9.4 L9.2 11.4 L8.0 12.6 L3.4 8.0 L4.6 6.8 L6.6 7.4 L9.4 4.6 L8.6 3.4 Z"/>' +
    '<line x1="5.7" y1="10.3" x2="2.4" y2="13.6"/>' +
    '</svg>';

const PIN_FILLED_SVG =
    '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" width="64" height="64">' +
    '<path d="M9.8 2.2 L13.8 6.2 L12.6 7.4 L11.4 6.6 L8.6 9.4 L9.2 11.4 L8.0 12.6 L3.4 8.0 L4.6 6.8 L6.6 7.4 L9.4 4.6 L8.6 3.4 Z" fill="currentColor"/>' +
    '<line x1="5.7" y1="10.3" x2="2.4" y2="13.6" stroke="currentColor" stroke-width="1.6" stroke-linecap="round"/>' +
    '</svg>';

const POPUP_ENTER_MS = 200;
const POPUP_EXIT_MS = 160;
const ENTER_SLIDE_OFFSET_PX = 10;
const EXIT_SLIDE_OFFSET_PX = 6;
const ENTER_SCALE = 0.96;
const EXIT_SCALE = 0.97;
const BASE_POPUP_WIDTH = 356;
const BASE_POPUP_HEIGHT = 420;
const BASE_WORK_AREA_MARGIN = 12;
const BASE_WINDOW_GAP = 10;
const BASE_CARET_GAP = 16;
const BASE_CARET_X_OFFSET = 24;
const BASE_POINTER_GAP = 14;
const BASE_POINTER_EDGE_INSET = 40;
const MAX_PREVIEW_CHARS = 280;
const TEXT_ENCODER = new TextEncoder();

function createSvgIcon(svg, colorHex) {
    const tinted = svg.replaceAll('currentColor', colorHex);
    return Gio.BytesIcon.new(new GLib.Bytes(TEXT_ENCODER.encode(tinted)));
}

function encodeFileUri(path) {
    try {
        return GLib.filename_to_uri(path, null)
            .replace(/"/g, '%22')
            .replace(/'/g, '%27')
            .replace(/;/g, '%3B')
            .replace(/\(/g, '%28')
            .replace(/\)/g, '%29');
    } catch {
        return null;
    }
}

function clampPreviewText(preview) {
    const raw = String(preview ?? '');
    if (raw.length <= MAX_PREVIEW_CHARS)
        return raw;
    const chars = Array.from(raw.slice(0, (MAX_PREVIEW_CHARS + 1) * 2));
    if (chars.length <= MAX_PREVIEW_CHARS)
        return raw;
    return `${chars.slice(0, MAX_PREVIEW_CHARS).join('').trimEnd()}…`;
}

function normalizePayload(payload) {
    const pinned = Array.isArray(payload?.pinned)
        ? payload.pinned.filter(item => item && typeof item === 'object')
        : [];
    const recent = Array.isArray(payload?.recent)
        ? payload.recent.filter(item => item && typeof item === 'object')
        : [];
    return {pinned, recent, fileAutoPaste: payload?.file_auto_paste === true};
}

export class ClipboardOverlayPopup {
    constructor({onAction = null, fileItems = () => []} = {}) {
        this._onAction = onAction;
        this._fileItems = fileItems;
        this._fileMode = false;
        this._destroyed = false;
        this._visible = false;
        this._grab = null;
        this._clickGesture = null;
        this._clickGestureAttached = false;
        this._keyController = null;
        this._keyControllerAttached = false;
        this._capturedEventId = 0;
        this._anchorX = 0;
        this._anchorY = 0;
        this._placedAbove = false;
        this._liveIbusCaret = null;
        this._dummyCursor = null;
        this._dummyCursorXId = 0;
        this._dummyCursorYId = 0;
        this._dummyCursorWId = 0;
        this._dummyCursorHId = 0;
        this._focusWindowChangedId = 0;
        this._payload = {pinned: [], recent: []};
        this._cards = [];
        this._focusedIndex = -1;

        this._attachCaretObservers();

        this._settings = St.Settings.get();
        this._colorSchemeId = this._settings.connect('notify::color-scheme', () => {
            if (this._destroyed)
                return;
            this._applyTheme();
            if (this._visible)
                this._rebuildContent(true);
        });
        this._monitorsChangedId = Main.layoutManager.connect('monitors-changed', () => {
            if (this._visible)
                this.hide(true);
        });
        this._overviewShowingId = Main.overview.connect('showing', () => {
            if (this._visible)
                this.hide(true);
        });

        this._container = new St.BoxLayout({
            orientation: Clutter.Orientation.VERTICAL,
            style_class: 'koe-clip-popup',
            reactive: true,
            can_focus: true,
            visible: false,
            x_expand: false,
            y_expand: false,
        });

        const header = new St.BoxLayout({
            orientation: Clutter.Orientation.HORIZONTAL,
            style_class: 'koe-clip-header',
            x_expand: true,
            y_align: Clutter.ActorAlign.CENTER,
        });

        this._headerIcon = new St.Icon({
            icon_size: 30,
            gicon: Gio.FileIcon.new(Gio.File.new_for_uri(import.meta.url).get_parent()
                .get_child('companions').get_child('koe.png')),
            style_class: 'koe-clip-header-icon',
            y_align: Clutter.ActorAlign.CENTER,
        });

        this._title = new St.Label({
            text: '剪贴板',
            style_class: 'koe-clip-title',
            x_expand: true,
            y_align: Clutter.ActorAlign.CENTER,
        });

        this._clearBtn = new St.Button({
            label: '清空最近',
            style_class: 'koe-clip-clear-btn',
            can_focus: false,
            reactive: false,
            track_hover: true,
            y_align: Clutter.ActorAlign.CENTER,
        });
        this._clearBtn.connect('clicked', () => {
            if (this._destroyed || !this._clearBtn.reactive)
                return;
            this._emitAction(this._fileMode ? 'clear_files' : 'clear_unpinned', 0);
        });

        header.add_child(this._headerIcon);
        header.add_child(this._title);
        this._fileBtn = new St.Button({
            style_class: 'koe-clip-clear-btn',
            can_focus: false, track_hover: true, y_align: Clutter.ActorAlign.CENTER,
        });
        this._fileBtn.connect('clicked', () => this._toggleFiles());
        header.add_child(this._fileBtn);
        header.add_child(this._clearBtn);

        this._scrollView = new St.ScrollView({
            style_class: 'koe-clip-scroll',
            hscrollbar_policy: St.PolicyType.NEVER,
            vscrollbar_policy: St.PolicyType.AUTOMATIC,
            overlay_scrollbars: false,
            x_expand: true,
            y_expand: true,
        });

        this._contentBox = new St.BoxLayout({
            orientation: Clutter.Orientation.VERTICAL,
            style_class: 'koe-clip-content',
            x_expand: true,
        });
        this._scrollView.set_child(this._contentBox);

        this._container.add_child(header);
        this._container.add_child(this._scrollView);
        this._keys = new St.Label({style_class: 'koe-clip-keys',
            x_align: Clutter.ActorAlign.CENTER});
        this._container.add_child(this._keys);

        Main.layoutManager.uiGroup.add_child(this._container);
        this._applyTheme();
    }

    _animationsEnabled() {
        if (!this._settings || !this._settings.enable_animations)
            return false;
        if (St.ReducedMotion && this._settings.reduced_motion === St.ReducedMotion.REDUCE)
            return false;
        return true;
    }

    show(x, y, payload, currentFiles = false) {
        if (this._destroyed)
            return;

        this._payload = normalizePayload(payload);
        this._fileMode = currentFiles && this._fileItems().length > 0;
        this._applyTheme();
        this._rebuildContent(false);

        this._container.remove_all_transitions();
        this._container.reactive = true;

        const wasVisible = this._visible;
        const shouldAnimate = !wasVisible && this._animationsEnabled();

        // Show and position before pushModal so the actor is mapped and receives key focus cleanly.
        this._container.translation_y = 0;
        this._container.scale_x = 1.0;
        this._container.scale_y = 1.0;
        this._container.opacity = shouldAnimate ? 0 : 255;
        this._container.visible = true;
        this._repositionClamped(x, y, true);

        if (!this._grab) {
            try {
                this._grab = Main.pushModal(this._container, {
                    actionMode: Shell.ActionMode.POPUP,
                });
            } catch (err) {
                this._container.visible = false;
                console.error(`[KOE-CopyLite] Failed to push modal for native popup: ${err?.message ?? err}`);
                return;
            }
            if (!this._grab) {
                this._container.visible = false;
                console.error('[KOE-CopyLite] Main.pushModal returned null grab for native popup');
                return;
            }
        }

        this._visible = true;
        try {
            this._attachModalActions();
            this._container.grab_key_focus();
        } catch (err) {
            console.error(`[KOE-CopyLite] Failed to attach modal input handlers: ${err?.message ?? err}`);
            this.hide(true);
            return;
        }

        if (shouldAnimate) {
            const enterOffset = this._placedAbove ? ENTER_SLIDE_OFFSET_PX : -ENTER_SLIDE_OFFSET_PX;
            this._container.pivot_point = new Graphene.Point({
                x: 0.5,
                y: this._placedAbove ? 1.0 : 0.0,
            });
            this._container.translation_y = enterOffset;
            this._container.scale_x = ENTER_SCALE;
            this._container.scale_y = ENTER_SCALE;
            this._container.ease({
                opacity: 255,
                translation_y: 0,
                scale_x: 1.0,
                scale_y: 1.0,
                duration: POPUP_ENTER_MS,
                mode: Clutter.AnimationMode.EASE_OUT_QUAD,
            });
        } else {
            this._container.translation_y = 0;
            this._container.scale_x = 1.0;
            this._container.scale_y = 1.0;
            this._container.opacity = 255;
        }
    }

    refreshFiles() {
        if (this._destroyed)
            return;
        if (this._visible)
            this._rebuildContent(true);
        else if (this._fileMode) {
            this._contentBox.destroy_all_children();
            this._cards = [];
            this._focusedIndex = -1;
            this._fileMode = false;
        }
    }

    _toggleFiles() {
        if (this._destroyed || !this._visible || !this._fileItems().length)
            return;
        this._fileMode = !this._fileMode;
        this._rebuildContent(false);
    }

    update(payload) {
        if (this._destroyed)
            return;
        this._payload = normalizePayload(payload);
        if (this._visible) {
            this._rebuildContent(true);
            this._repositionClamped(this._anchorX, this._anchorY, false);
        }
    }

    hide(emitDismissed = false) {
        if (this._destroyed || (!this._visible && !this._grab))
            return;

        this._visible = false;
        this._detachModalActions();
        this._popModal();

        if (this._container) {
            this._container.reactive = false;
            this._container.remove_all_transitions();
            if (this._animationsEnabled() && this._container.visible) {
                const exitOffset = this._placedAbove ? EXIT_SLIDE_OFFSET_PX : -EXIT_SLIDE_OFFSET_PX;
                this._container.pivot_point = new Graphene.Point({
                    x: 0.5,
                    y: this._placedAbove ? 1.0 : 0.0,
                });
                this._container.ease({
                    opacity: 0,
                    translation_y: exitOffset,
                    scale_x: EXIT_SCALE,
                    scale_y: EXIT_SCALE,
                    duration: POPUP_EXIT_MS,
                    mode: Clutter.AnimationMode.EASE_IN_QUAD,
                    onComplete: () => {
                        if (!this._visible && this._container) {
                            this._container.visible = false;
                            this._container.translation_y = 0;
                            this._container.scale_x = 1.0;
                            this._container.scale_y = 1.0;
                            this._container.opacity = 0;
                        }
                    },
                });
            } else {
                this._container.visible = false;
                this._container.translation_y = 0;
                this._container.scale_x = 1.0;
                this._container.scale_y = 1.0;
                this._container.opacity = 255;
            }
        }

        if (emitDismissed)
            this._emitAction('dismissed', 0);
    }

    isVisible() {
        return !this._destroyed && this._visible;
    }

    /**
     * Strictly synchronous teardown invoked on extension disable (including screen lock).
     */
    destroy() {
        if (this._destroyed)
            return;
        this._destroyed = true;
        this._visible = false;

        this._detachModalActions();
        this._detachCaretObservers();
        this._popModal();
        this._clickGesture = null;
        this._keyController = null;

        if (this._overviewShowingId !== 0) {
            Main.overview.disconnect(this._overviewShowingId);
            this._overviewShowingId = 0;
        }
        if (this._monitorsChangedId !== 0) {
            Main.layoutManager.disconnect(this._monitorsChangedId);
            this._monitorsChangedId = 0;
        }
        if (this._colorSchemeId !== 0 && this._settings) {
            this._settings.disconnect(this._colorSchemeId);
            this._colorSchemeId = 0;
        }

        this._cards = [];
        this._payload = {pinned: [], recent: []};

        if (this._container) {
            this._container.remove_all_transitions();
            const parent = this._container.get_parent();
            if (parent)
                parent.remove_child(this._container);
            this._container.destroy();
            this._container = null;
        }

        this._headerIcon = null;
        this._title = null;
        this._keys = null;
        this._clearBtn = null;
        this._scrollView = null;
        this._contentBox = null;
        this._settings = null;
        this._onAction = null;
    }

    _attachCaretObservers() {
        try {
            this._focusWindowChangedId = global.display.connect('notify::focus-window', () => {
                this._liveIbusCaret = null;
            });
        } catch {
            this._focusWindowChangedId = 0;
        }

        try {
            const dummy = IBusManager.getIBusManager()?._candidatePopup?._dummyCursor ?? null;
            if (!dummy)
                return;
            this._dummyCursor = dummy;
            this._dummyCursorXId = dummy.connect('notify::x', () => this._recordIbusCaret());
            this._dummyCursorYId = dummy.connect('notify::y', () => this._recordIbusCaret());
            this._dummyCursorWId = dummy.connect('notify::width', () => this._recordIbusCaret());
            this._dummyCursorHId = dummy.connect('notify::height', () => this._recordIbusCaret());
        } catch {
            this._dummyCursor = null;
        }
    }

    _detachCaretObservers() {
        if (this._focusWindowChangedId !== 0) {
            global.display.disconnect(this._focusWindowChangedId);
            this._focusWindowChangedId = 0;
        }
        if (this._dummyCursor) {
            if (this._dummyCursorXId !== 0)
                this._dummyCursor.disconnect(this._dummyCursorXId);
            if (this._dummyCursorYId !== 0)
                this._dummyCursor.disconnect(this._dummyCursorYId);
            if (this._dummyCursorWId !== 0)
                this._dummyCursor.disconnect(this._dummyCursorWId);
            if (this._dummyCursorHId !== 0)
                this._dummyCursor.disconnect(this._dummyCursorHId);
            this._dummyCursor = null;
        }
        this._dummyCursorXId = 0;
        this._dummyCursorYId = 0;
        this._dummyCursorWId = 0;
        this._dummyCursorHId = 0;
        this._liveIbusCaret = null;
    }

    _recordIbusCaret() {
        if (this._destroyed || !this._dummyCursor)
            return;
        const win = global.display.get_focus_window();
        if (!win)
            return;
        const [x, y] = this._dummyCursor.get_position();
        const [width, height] = this._dummyCursor.get_size();
        if (!Number.isFinite(x) || !Number.isFinite(y))
            return;
        if (x === 0 && y === 0 && width === 0 && height === 0)
            return;
        this._liveIbusCaret = {
            win,
            x,
            y,
            width: Math.max(0, Number(width) || 0),
            height: Math.max(0, Number(height) || 0),
        };
    }

    _isCaretInsideRect(caret, rect) {
        if (!rect || rect.width <= 0 || rect.height <= 0)
            return true;
        const pad = 16;
        return (
            caret.x >= rect.x - pad &&
            caret.x <= rect.x + rect.width + pad &&
            caret.y >= rect.y - pad &&
            caret.y <= rect.y + rect.height + pad
        );
    }

    _getActiveCaretRect(focused, focusedRect) {
        // 1) Native Wayland text-input-v3 caret from GNOME Shell's InputMethod.
        try {
            const im = Main.inputMethod;
            if (im?.currentFocus && im._cursorRect) {
                const raw = im._cursorRect;
                let rx = Number(raw.x);
                let ry = Number(raw.y);
                let rw = Math.max(0, Number(raw.width) || 0);
                let rh = Math.max(0, Number(raw.height) || 0);
                if (
                    Number.isFinite(rx) &&
                    Number.isFinite(ry) &&
                    !(rx === 0 && ry === 0 && rw === 0 && rh === 0)
                ) {
                    if (focused && typeof focused.protocol_to_stage_rect === 'function') {
                        try {
                            const converted = focused.protocol_to_stage_rect(new Mtk.Rectangle({
                                x: Math.round(rx),
                                y: Math.round(ry),
                                width: Math.round(rw),
                                height: Math.round(rh),
                            }));
                            if (converted && Number.isFinite(converted.x) && Number.isFinite(converted.y)) {
                                rx = converted.x;
                                ry = converted.y;
                                rw = Math.max(0, converted.width);
                                rh = Math.max(0, converted.height);
                            }
                        } catch {
                            // Keep raw coordinates if conversion is unavailable.
                        }
                    }
                    const candidate = {x: rx, y: ry, width: rw, height: rh};
                    if (this._isCaretInsideRect(candidate, focusedRect))
                        return candidate;
                }
            }
        } catch {
            // Ignore InputMethod inspection errors and fall through.
        }

        // 2) Live IBus candidate-popup caret updated for the currently focused window.
        if (this._liveIbusCaret && focused && this._liveIbusCaret.win === focused) {
            if (this._isCaretInsideRect(this._liveIbusCaret, focusedRect))
                return this._liveIbusCaret;
        }

        return null;
    }

    _computeCaretPosition(popupW, popupH, scaleFactor) {
        const focused = global.display.get_focus_window();
        const focusedRect = focused ? focused.get_frame_rect() : null;
        const caret = this._getActiveCaretRect(focused, focusedRect);
        if (!caret)
            return null;

        const monitorIdx = this._findMonitorIndexForPoint(caret.x, caret.y);
        const workspace = global.workspace_manager.get_active_workspace();
        const ma = workspace?.get_work_area_for_monitor(monitorIdx);
        if (!ma || ma.width <= 0 || ma.height <= 0)
            return null;

        const margin = Math.round(BASE_WORK_AREA_MARGIN * scaleFactor);
        const gap = Math.round(BASE_CARET_GAP * scaleFactor);
        const xOffset = Math.round(BASE_CARET_X_OFFSET * scaleFactor);
        const caretH = Math.min(
            Math.max(Math.round(caret.height), Math.round(20 * scaleFactor)),
            Math.round(160 * scaleFactor)
        );

        const minX = ma.x + margin;
        const maxX = Math.max(minX, ma.x + ma.width - popupW - margin);
        const minY = ma.y + margin;
        const maxY = Math.max(minY, ma.y + ma.height - popupH - margin);
        const maBottom = ma.y + ma.height - margin;

        const rawX = Math.round(caret.x - xOffset);
        const below = Math.round(caret.y + caretH + gap);
        const above = Math.round(caret.y - popupH - gap);

        let rawY;
        let placedAbove = false;
        if (below + popupH <= maBottom) {
            rawY = below;
            placedAbove = false;
        } else if (above >= minY) {
            rawY = above;
            placedAbove = true;
        } else {
            const spaceBelow = maBottom - (caret.y + caretH + gap);
            const spaceAbove = (caret.y - gap) - minY;
            if (spaceBelow >= spaceAbove) {
                rawY = below;
                placedAbove = false;
            } else {
                rawY = above;
                placedAbove = true;
            }
        }

        return {
            x: Math.min(Math.max(rawX, minX), maxX),
            y: Math.min(Math.max(rawY, minY), maxY),
            placedAbove,
        };
    }

    _getScaleFactor() {
        try {
            return St.ThemeContext.get_for_stage(global.stage)?.scale_factor || 1;
        } catch {
            return 1;
        }
    }

    _findMonitorIndexForPoint(x, y) {
        const monitors = Main.layoutManager.monitors ?? [];
        for (let i = 0; i < monitors.length; i++) {
            const m = monitors[i];
            if (x >= m.x && x < m.x + m.width && y >= m.y && y < m.y + m.height)
                return i;
        }
        const cur = global.display.get_current_monitor();
        if (cur >= 0)
            return cur;
        return global.display.get_primary_monitor();
    }

    _computeHiDpiPosition(popupW, popupH, scaleFactor) {
        const focused = global.display.get_focus_window();
        const focusedRect = focused ? focused.get_frame_rect() : null;
        const [px, py] = global.get_pointer();

        let monitorIdx;
        if (focusedRect && focusedRect.width > 0 && focusedRect.height > 0)
            monitorIdx = global.display.get_monitor_index_for_rect(focusedRect);
        else
            monitorIdx = global.display.get_current_monitor();
        if (monitorIdx < 0)
            monitorIdx = global.display.get_primary_monitor();

        const workspace = global.workspace_manager.get_active_workspace();
        const ma = workspace?.get_work_area_for_monitor(monitorIdx);
        if (!ma || ma.width <= 0 || ma.height <= 0)
            return null;

        const margin = Math.round(BASE_WORK_AREA_MARGIN * scaleFactor);
        const winGap = Math.round(BASE_WINDOW_GAP * scaleFactor);
        const ptrGap = Math.round(BASE_POINTER_GAP * scaleFactor);
        const edgeInset = Math.round(BASE_POINTER_EDGE_INSET * scaleFactor);

        const minX = ma.x + margin;
        const maxX = Math.max(minX, ma.x + ma.width - popupW - margin);
        const minY = ma.y + margin;
        const maxY = Math.max(minY, ma.y + ma.height - popupH - margin);
        const maBottom = ma.y + ma.height - margin;

        let rawX;
        let rawY;

        if (focusedRect && focusedRect.width > 0 && focusedRect.height > 0) {
            const win = focusedRect;
            if (win.width >= popupW && px >= win.x && px <= win.x + win.width) {
                const winMinX = win.x + margin;
                const winMaxX = win.x + win.width - popupW - margin;
                rawX = winMinX <= winMaxX
                    ? Math.min(Math.max(Math.round(px - popupW / 2), winMinX), winMaxX)
                    : Math.round(win.x + (win.width - popupW) / 2);
            } else {
                rawX = Math.round(win.x + (win.width - popupW) / 2);
            }

            const isCompact = win.height <= Math.trunc((ma.height * 6) / 10);
            const pointerInWin =
                px >= win.x && px <= win.x + win.width &&
                py >= win.y && py <= win.y + win.height;

            if (isCompact && !pointerInWin) {
                const below = win.y + win.height + winGap;
                const above = win.y - popupH - winGap;
                rawY = below + popupH <= maBottom ? below : (above >= minY ? above : below);
            } else {
                const ayMin = win.y + edgeInset;
                const ayMax = win.y + win.height - edgeInset;
                const ay = ayMin <= ayMax
                    ? Math.min(Math.max(py, ayMin), ayMax)
                    : Math.round(win.y + win.height / 2);
                const below = ay + ptrGap;
                const above = ay - popupH - ptrGap;
                rawY = below + popupH <= maBottom ? below : (above >= minY ? above : below);
            }
        } else {
            rawX = Math.round(px - popupW / 2);
            const below = py + ptrGap;
            const above = py - popupH - ptrGap;
            rawY = below + popupH <= maBottom ? below : (above >= minY ? above : below);
        }

        return {
            x: Math.min(Math.max(rawX, minX), maxX),
            y: Math.min(Math.max(rawY, minY), maxY),
        };
    }

    _repositionClamped(x, y, allowHiDpiRecompute = false) {
        const scaleFactor = this._getScaleFactor();
        const margin = Math.round(BASE_WORK_AREA_MARGIN * scaleFactor);
        let popupW = Math.round(BASE_POPUP_WIDTH * scaleFactor);
        let popupH = Math.round(BASE_POPUP_HEIGHT * scaleFactor);

        try {
            this._container.ensure_style();
            const [, natW] = this._container.get_preferred_width(-1);
            if (Number.isFinite(natW) && natW > 0)
                popupW = Math.ceil(natW);
            const [, natH] = this._container.get_preferred_height(popupW);
            if (Number.isFinite(natH) && natH > 0)
                popupH = Math.min(Math.ceil(natH), Math.round(BASE_POPUP_HEIGHT * scaleFactor));
        } catch {
            // Fall back to scaled nominal dimensions if theme node is unavailable.
        }

        let rawX = Math.trunc(Number(x) || 0);
        let rawY = Math.trunc(Number(y) || 0);

        if (allowHiDpiRecompute) {
            const caretCoords = this._computeCaretPosition(popupW, popupH, scaleFactor);
            if (caretCoords) {
                rawX = caretCoords.x;
                rawY = caretCoords.y;
                this._placedAbove = caretCoords.placedAbove;
            } else if (scaleFactor > 1) {
                const hiDpiCoords = this._computeHiDpiPosition(popupW, popupH, scaleFactor);
                if (hiDpiCoords) {
                    rawX = hiDpiCoords.x;
                    rawY = hiDpiCoords.y;
                }
                const [, ptrY] = global.get_pointer();
                this._placedAbove = rawY + popupH <= ptrY + 4;
            } else {
                const [, ptrY] = global.get_pointer();
                this._placedAbove = rawY + popupH <= ptrY + 4;
            }
        }

        this._anchorX = rawX;
        this._anchorY = rawY;

        const monitorIdx = this._findMonitorIndexForPoint(rawX, rawY);
        const workspace = global.workspace_manager.get_active_workspace();
        const workArea = workspace?.get_work_area_for_monitor(monitorIdx);
        if (!workArea || workArea.width <= 0 || workArea.height <= 0) {
            this._container.set_position(rawX, rawY);
            return;
        }

        const minX = workArea.x + margin;
        const maxX = Math.max(minX, workArea.x + workArea.width - popupW - margin);
        const minY = workArea.y + margin;
        const maxY = Math.max(minY, workArea.y + workArea.height - popupH - margin);

        const clampedX = Math.min(Math.max(rawX, minX), maxX);
        const clampedY = Math.min(Math.max(rawY, minY), maxY);
        this._container.set_position(clampedX, clampedY);
    }

    _isLight() {
        return this._settings.color_scheme !== St.SystemColorScheme.PREFER_DARK;
    }

    _applyTheme() {
        const light = this._isLight();
        if (light) {
            this._container.remove_style_class_name('koe-clip-dark');
            this._container.add_style_class_name('koe-clip-light');
        } else {
            this._container.remove_style_class_name('koe-clip-light');
            this._container.add_style_class_name('koe-clip-dark');
        }

    }

    _rebuildContent(preserveFocus) {
        const prevItemId = preserveFocus && this._focusedIndex >= 0 && this._focusedIndex < this._cards.length
            ? this._cards[this._focusedIndex].itemId
            : null;
        const prevIndex = this._focusedIndex;

        this._contentBox.destroy_all_children();
        this._cards = [];
        this._focusedIndex = -1;

        const files = this._fileItems();
        if (!files.length)
            this._fileMode = false;
        this._fileBtn.visible = files.length > 0;
        this._keys.text = '↑ ↓  选择     Enter  使用     ' +
            (files.length ? 'Tab  切换     ' : '') + 'Esc  关闭';
        this._fileBtn.label = this._fileMode ? '文字和图片' : '文件 · ' + files.length;
        this._title.text = this._fileMode ? '最近文件' : '剪贴板';
        this._clearBtn.label = this._fileMode ? '清空文件记录' : '清空最近';
        const pinned = this._fileMode ? [] : this._payload.pinned;
        const recent = this._fileMode ? files : this._payload.recent;
        const hasRecent = recent.length > 0 || files.length > 0;
        this._clearBtn.reactive = hasRecent;
        if (hasRecent) {
            this._clearBtn.remove_style_pseudo_class('insensitive');
            this._clearBtn.remove_style_class_name('disabled');
        } else {
            this._clearBtn.add_style_pseudo_class('insensitive');
            this._clearBtn.add_style_class_name('disabled');
        }

        if (pinned.length === 0 && recent.length === 0) {
            this._contentBox.y_expand = true;
            this._contentBox.y_align = Clutter.ActorAlign.FILL;
            const emptyWrap = new St.Bin({
                x_expand: true,
                y_expand: true,
                x_align: Clutter.ActorAlign.CENTER,
                y_align: Clutter.ActorAlign.CENTER,
                child: new St.Label({
                    text: files.length ? '按 Tab 查看本次会话的文件' : '剪贴板为空',
                    style_class: 'koe-clip-empty',
                }),
            });
            this._contentBox.add_child(emptyWrap);
            if (!preserveFocus && this._scrollView?.vadjustment)
                this._scrollView.vadjustment.value = 0;
            return;
        }

        this._contentBox.y_expand = false;
        this._contentBox.y_align = Clutter.ActorAlign.START;

        if (pinned.length > 0) {
            this._contentBox.add_child(new St.Label({
                text: '已固定   ' + pinned.length,
                style_class: 'koe-clip-section-title',
                x_align: Clutter.ActorAlign.START,
            }));
            for (const item of pinned)
                this._appendCard(item);
        }

        if (recent.length > 0) {
            this._contentBox.add_child(new St.Label({
                text: !this._fileMode ? '最近复制   ' + recent.length : this._payload.fileAutoPaste
                    ? '本次会话  ·  在文件管理器粘贴，其他窗口仅复制'
                    : '本次会话  ·  选中文件后仅复制',
                style_class: 'koe-clip-section-title',
                x_align: Clutter.ActorAlign.START,
            }));
            for (const item of recent)
                this._appendCard(item, this._fileMode ? item.files : null);
        }

        if (!preserveFocus && this._scrollView?.vadjustment)
            this._scrollView.vadjustment.value = 0;

        if (this._cards.length > 0) {
            let nextIndex = 0;
            if (prevItemId !== null) {
                const match = this._cards.findIndex(c => c.itemId === prevItemId);
                nextIndex = match >= 0
                    ? match
                    : Math.min(Math.max(prevIndex, 0), this._cards.length - 1);
            }
            this._setFocusedIndex(nextIndex, false);
        }
    }

    _appendCard(item, files = null) {
        const light = this._isLight();
        const itemId = Number(item.id);
        const pinned = Boolean(item.pinned);

        const card = new St.BoxLayout({
            orientation: Clutter.Orientation.HORIZONTAL,
            style_class: pinned ? 'koe-clip-card pinned' : 'koe-clip-card',
            x_expand: true,
            y_expand: false,
            y_align: Clutter.ActorAlign.START,
            reactive: true,
            track_hover: true,
        });

        const bodyContent = files ? fileSummary(files) : item.kind === 'image'
            ? this._buildImagePreview(item)
            : this._buildTextPreview(item.preview ?? '');

        const bodyBtn = new St.Button({
            style_class: 'koe-clip-card-body',
            x_expand: true,
            y_expand: false,
            x_align: Clutter.ActorAlign.FILL,
            y_align: Clutter.ActorAlign.CENTER,
            can_focus: false,
            child: bodyContent,
        });
        bodyBtn.connect('clicked', () => {
            if (this._destroyed)
                return;
            this.hide(false);
            this._emitAction('activate', itemId);
        });

        const actions = new St.BoxLayout({
            orientation: Clutter.Orientation.HORIZONTAL,
            style_class: 'koe-clip-card-actions',
            x_align: Clutter.ActorAlign.END,
            y_align: Clutter.ActorAlign.CENTER,
        });

        if (!files)
            actions.add_child(this._pinButton(itemId, pinned, light));

        const deleteBtn = new St.Button({
            style_class: 'koe-clip-action-btn koe-clip-delete-btn',
            can_focus: false,
            track_hover: true,
            x_align: Clutter.ActorAlign.CENTER,
            y_align: Clutter.ActorAlign.CENTER,
            child: new St.Icon({
                icon_name: 'user-trash-symbolic',
                icon_size: 14,
            }),
        });
        deleteBtn.connect('clicked', () => {
            if (this._destroyed)
                return;
            this._emitAction('delete', itemId);
        });

        actions.add_child(deleteBtn);

        card.add_child(bodyBtn);
        card.add_child(actions);

        this._contentBox.add_child(card);
        this._cards.push({actor: card, itemId});
    }

    _pinButton(itemId, pinned, light) {
        const pinColor = pinned
            ? (light ? '#096d61' : '#8cead2')
            : (light ? '#3e3e46' : '#d4d4da');
        const pinSvg = pinned ? PIN_FILLED_SVG : PIN_OUTLINE_SVG;
        const pinBtn = new St.Button({
            style_class: pinned
                ? 'koe-clip-action-btn koe-clip-pin-btn pinned'
                : 'koe-clip-action-btn koe-clip-pin-btn',
            can_focus: false,
            track_hover: true,
            x_align: Clutter.ActorAlign.CENTER,
            y_align: Clutter.ActorAlign.CENTER,
            child: new St.Icon({
                gicon: createSvgIcon(pinSvg, pinColor),
                icon_size: 14,
            }),
        });
        pinBtn.connect('clicked', () => {
            if (this._destroyed)
                return;
            this._emitAction('toggle_pin', itemId);
        });
        return pinBtn;
    }

    _buildTextPreview(preview) {
        const kind = previewKind(preview);
        const keepEnd = kind === 'path' || kind === 'url';
        const label = new St.Label({
            text: keepEnd ? shortLabel(String(preview), MAX_PREVIEW_CHARS) : clampPreviewText(preview),
            style_class: 'koe-clip-card-text',
            x_expand: true,
            y_align: Clutter.ActorAlign.CENTER,
        });
        const ct = label.clutter_text;
        ct.line_wrap = !keepEnd;
        ct.line_wrap_mode = Pango.WrapMode.WORD_CHAR;
        ct.ellipsize = keepEnd ? Pango.EllipsizeMode.MIDDLE : Pango.EllipsizeMode.END;
        ct.single_line_mode = keepEnd;
        const row = new St.BoxLayout({style_class: 'koe-clip-text-row', x_expand: true});
        row.add_child(new St.Icon({
            icon_name: TYPE_ICONS[kind],
            icon_size: 15,
            style_class: 'koe-clip-type ' + kind,
            y_align: Clutter.ActorAlign.CENTER,
        }));
        row.add_child(label);
        return row;
    }

    _buildImagePreview(item) {
        const frame = new St.Widget({
            layout_manager: new Clutter.BinLayout(),
            style_class: 'koe-clip-image-frame',
            x_expand: true,
        });

        const path = item.image_path;
        const hasValidPath = typeof path === 'string' && path.length > 0;
        const exists = hasValidPath && Gio.File.new_for_path(path).query_exists(null);
        const uri = exists ? encodeFileUri(path) : null;

        if (uri) {
            frame.style =
                `background-image: url("${uri}"); ` +
                'background-size: cover; background-position: center; ' +
                'border-radius: 9px; height: 60px;';
        } else {
            frame.add_child(new St.Label({
                text: '图片不可用',
                style_class: 'koe-clip-image-missing',
                x_align: Clutter.ActorAlign.CENTER,
                y_align: Clutter.ActorAlign.CENTER,
            }));
        }

        const width = Number(item.width) || 0;
        const height = Number(item.height) || 0;
        const format = item.format ? String(item.format) : '';
        if (width > 0 && height > 0) {
            const pillText = format ? `${width} × ${height} · ${format}` : `${width} × ${height}`;
            frame.add_child(new St.Label({
                text: pillText,
                style_class: 'koe-clip-image-pill',
                x_expand: true,
                y_expand: true,
                x_align: Clutter.ActorAlign.START,
                y_align: Clutter.ActorAlign.END,
            }));
        }

        return frame;
    }

    _setFocusedIndex(nextIndex, scroll = true) {
        if (this._cards.length === 0) {
            this._focusedIndex = -1;
            return;
        }
        const clamped = Math.min(Math.max(nextIndex, 0), this._cards.length - 1);
        if (this._focusedIndex >= 0 && this._focusedIndex < this._cards.length)
            this._cards[this._focusedIndex].actor.remove_style_class_name('focused');

        this._focusedIndex = clamped;
        const target = this._cards[clamped].actor;
        target.add_style_class_name('focused');
        if (scroll)
            this._scrollCardIntoView(target);
    }

    _scrollCardIntoView(actor) {
        const adj = this._scrollView?.vadjustment;
        if (!adj || actor.height <= 0 || adj.page_size <= 0)
            return;

        const [, actorY] = actor.get_transformed_position();
        const [, contentY] = this._contentBox.get_transformed_position();
        const top = actorY - contentY;
        const bottom = top + actor.height;
        const maxVal = Math.max(0, adj.upper - adj.page_size);

        if (top < adj.value)
            adj.value = Math.max(0, top);
        else if (bottom > adj.value + adj.page_size)
            adj.value = Math.min(maxVal, bottom - adj.page_size);
    }

    _handleKeyPress(symbol, mods = 0) {
        if (this._destroyed || !this._visible)
            return Clutter.EVENT_PROPAGATE;

        const superMask = Clutter.ModifierType.SUPER_MASK | Clutter.ModifierType.MOD4_MASK;
        const superHeld = (mods & superMask) !== 0;
        if (symbol === Clutter.KEY_Escape ||
            (superHeld && (symbol === Clutter.KEY_v || symbol === Clutter.KEY_V))) {
            this.hide(true);
            return Clutter.EVENT_STOP;
        }
        if (symbol === Clutter.KEY_Tab && this._fileItems().length) {
            this._toggleFiles();
            return Clutter.EVENT_STOP;
        }
        if (symbol === Clutter.KEY_Up) {
            if (this._cards.length > 0)
                this._setFocusedIndex(this._focusedIndex <= 0 ? 0 : this._focusedIndex - 1);
            return Clutter.EVENT_STOP;
        }
        if (symbol === Clutter.KEY_Down) {
            if (this._cards.length > 0) {
                const next = this._focusedIndex < 0 ? 0 : this._focusedIndex + 1;
                this._setFocusedIndex(next);
            }
            return Clutter.EVENT_STOP;
        }
        if (symbol === Clutter.KEY_Return || symbol === Clutter.KEY_KP_Enter) {
            if (this._focusedIndex >= 0 && this._focusedIndex < this._cards.length) {
                const itemId = this._cards[this._focusedIndex].itemId;
                this.hide(false);
                this._emitAction('activate', itemId);
            }
            return Clutter.EVENT_STOP;
        }
        if (symbol === Clutter.KEY_Delete) {
            if (this._focusedIndex >= 0 && this._focusedIndex < this._cards.length) {
                const itemId = this._cards[this._focusedIndex].itemId;
                this._emitAction('delete', itemId);
            }
            return Clutter.EVENT_STOP;
        }

        return Clutter.EVENT_PROPAGATE;
    }

    _onContainerCapturedEvent(event) {
        try {
            if (this._destroyed || !this._visible)
                return Clutter.EVENT_PROPAGATE;

            const type = event.type();
            if (type === Clutter.EventType.KEY_PRESS)
                return this._handleKeyPress(event.get_key_symbol(), event.get_state());
            return Clutter.EVENT_PROPAGATE;
        } catch (err) {
            console.error(`[KOE-CopyLite] Popup captured-event error: ${err?.message ?? err}`);
            this.hide(true);
            return Clutter.EVENT_STOP;
        }
    }

    _attachModalActions() {
        // Attach to this._container (the grabbed actor), NOT global.stage:
        // Mutter routes grab events starting at the grab root and never emits them to global.stage.
        if (!this._clickGesture) {
            this._clickGesture = new Clutter.ClickGesture({
                recognize_on_press: true,
            });
            this._clickGesture.connect('may-recognize', () => {
                try {
                    if (this._destroyed || !this._visible)
                        return false;
                    const event = this._clickGesture.get_point_event(0);
                    const targetActor = event ? global.stage.get_event_actor(event) : null;
                    return !targetActor || !this._container.contains(targetActor);
                } catch (err) {
                    console.error(`[KOE-CopyLite] ClickGesture may-recognize error: ${err?.message ?? err}`);
                    return true;
                }
            });
            this._clickGesture.connect('recognize', () => {
                this.hide(true);
            });
        }
        if (!this._clickGestureAttached) {
            this._container.add_action_full(
                'koe-clip-outside-click',
                Clutter.EventPhase.CAPTURE,
                this._clickGesture
            );
            this._clickGestureAttached = true;
        }

        if (typeof Clutter.KeyController === 'function') {
            if (!this._keyController) {
                this._keyController = new Clutter.KeyController();
                this._keyController.connect('key-press', () => {
                    try {
                        if (this._destroyed || !this._visible)
                            return Clutter.EVENT_PROPAGATE;
                        const [ok, symbol] = this._keyController.get_key();
                        if (!ok)
                            return Clutter.EVENT_PROPAGATE;
                        let mods = 0;
                        if (typeof this._keyController.get_state === 'function') {
                            const [stateOk, pressed] = this._keyController.get_state();
                            if (stateOk)
                                mods = pressed;
                        }
                        return this._handleKeyPress(symbol, mods);
                    } catch (err) {
                        console.error(`[KOE-CopyLite] KeyController error: ${err?.message ?? err}`);
                        this.hide(true);
                        return Clutter.EVENT_STOP;
                    }
                });
            }
            if (!this._keyControllerAttached) {
                this._container.add_action_full(
                    'koe-clip-key-controller',
                    Clutter.EventPhase.CAPTURE,
                    this._keyController
                );
                this._keyControllerAttached = true;
            }
        } else if (this._capturedEventId === 0) {
            this._capturedEventId = this._container.connect(
                'captured-event',
                (_actor, event) => this._onContainerCapturedEvent(event)
            );
        }
    }

    _detachModalActions() {
        if (this._clickGestureAttached && this._container && this._clickGesture) {
            this._container.remove_action(this._clickGesture);
            this._clickGestureAttached = false;
        }
        if (this._keyControllerAttached && this._container && this._keyController) {
            this._container.remove_action(this._keyController);
            this._keyControllerAttached = false;
        }
        if (this._capturedEventId !== 0 && this._container) {
            this._container.disconnect(this._capturedEventId);
            this._capturedEventId = 0;
        }
    }

    _emitAction(action, itemId) {
        if (this._destroyed || !this._onAction)
            return;
        this._onAction(action, itemId);
    }

    _popModal() {
        if (!this._grab)
            return;
        const grab = this._grab;
        this._grab = null;
        try {
            Main.popModal(grab);
        } catch (err) {
            console.error(`[KOE-CopyLite] Main.popModal failed: ${err?.message ?? err}`);
        }
    }
}
