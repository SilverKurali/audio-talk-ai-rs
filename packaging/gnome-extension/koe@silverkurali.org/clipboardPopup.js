import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Pango from 'gi://Pango';
import Shell from 'gi://Shell';
import St from 'gi://St';

import * as Main from 'resource:///org/gnome/shell/ui/main.js';

const HEADER_STACK_SVG =
    '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" width="64" height="64">' +
    '<rect x="6" y="2.5" width="9.5" height="9.5" rx="2.6" fill="currentColor" opacity="0.28"/>' +
    '<rect x="2.5" y="6" width="9.5" height="9.5" rx="2.6" fill="currentColor" opacity="0.90"/>' +
    '</svg>';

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

const FADE_DURATION_MS = 120;
const TEXT_ENCODER = new TextEncoder();

function createSvgIcon(svg, colorHex) {
    const tinted = svg.replaceAll('currentColor', colorHex);
    return new Gio.BytesIcon(new GLib.Bytes(TEXT_ENCODER.encode(tinted)));
}

function encodeFileUri(path) {
    try {
        return GLib.filename_to_uri(path, null)
            .replace(/"/g, '%22')
            .replace(/\(/g, '%28')
            .replace(/\)/g, '%29');
    } catch {
        return null;
    }
}

function normalizePayload(payload) {
    const pinned = Array.isArray(payload?.pinned)
        ? payload.pinned.filter(item => item && typeof item === 'object')
        : [];
    const recent = Array.isArray(payload?.recent)
        ? payload.recent.filter(item => item && typeof item === 'object')
        : [];
    return {pinned, recent};
}

export class ClipboardOverlayPopup {
    constructor({onAction = null} = {}) {
        this._onAction = onAction;
        this._destroyed = false;
        this._visible = false;
        this._grab = null;
        this._capturedEventId = 0;
        this._payload = {pinned: [], recent: []};
        this._cards = [];
        this._focusedIndex = -1;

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
            icon_size: 18,
            style_class: 'koe-clip-header-icon',
            y_align: Clutter.ActorAlign.CENTER,
        });

        const title = new St.Label({
            text: '剪贴板',
            style_class: 'koe-clip-title',
            x_expand: true,
            y_align: Clutter.ActorAlign.CENTER,
        });

        this._clearBtn = new St.Button({
            label: '全部清除',
            style_class: 'koe-clip-clear-btn',
            can_focus: false,
            reactive: false,
            track_hover: true,
            y_align: Clutter.ActorAlign.CENTER,
        });
        this._clearBtn.connect('clicked', () => {
            if (this._destroyed || !this._clearBtn.reactive)
                return;
            this._emitAction('clear_unpinned', 0);
        });

        header.add_child(this._headerIcon);
        header.add_child(title);
        header.add_child(this._clearBtn);

        this._scrollView = new St.ScrollView({
            style_class: 'koe-clip-scroll',
            hscrollbar_policy: St.PolicyType.NEVER,
            vscrollbar_policy: St.PolicyType.AUTOMATIC,
            overlay_scrollbars: true,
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

        Main.layoutManager.uiGroup.add_child(this._container);
        this._applyTheme();
    }

    show(x, y, payload) {
        if (this._destroyed)
            return;

        this._payload = normalizePayload(payload);
        this._applyTheme();
        this._rebuildContent(false);

        this._container.remove_all_transitions();
        this._container.set_position(Math.trunc(x), Math.trunc(y));

        const wasVisible = this._visible;

        if (!this._grab) {
            try {
                this._grab = Main.pushModal(this._container, {
                    actionMode: Shell.ActionMode.POPUP,
                });
            } catch (err) {
                console.error(`[KOE-CopyLite] Failed to push modal for native popup: ${err?.message ?? err}`);
                return;
            }
            if (!this._grab) {
                console.error('[KOE-CopyLite] Main.pushModal returned null grab for native popup');
                return;
            }
        }

        this._visible = true;
        if (this._capturedEventId === 0) {
            this._capturedEventId = global.stage.connect(
                'captured-event',
                (_actor, event) => this._onCapturedEvent(event)
            );
        }

        const reducedMotion = Boolean(
            St.ReducedMotion && this._settings.reduced_motion === St.ReducedMotion.REDUCE
        );
        const shouldAnimate = !wasVisible &&
            Boolean(this._settings.enable_animations) &&
            !reducedMotion;
        if (shouldAnimate) {
            this._container.opacity = 0;
            this._container.visible = true;
            this._container.ease({
                opacity: 255,
                duration: FADE_DURATION_MS,
                mode: Clutter.AnimationMode.EASE_OUT_QUAD,
            });
        } else {
            this._container.opacity = 255;
            this._container.visible = true;
        }
    }

    update(payload) {
        if (this._destroyed)
            return;
        this._payload = normalizePayload(payload);
        if (this._visible)
            this._rebuildContent(true);
    }

    hide(emitDismissed = false) {
        if (this._destroyed || !this._visible)
            return;

        this._visible = false;
        this._container.remove_all_transitions();
        this._container.visible = false;
        this._container.opacity = 255;

        this._disconnectCapturedEvent();
        this._popModal();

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

        this._disconnectCapturedEvent();
        this._popModal();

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
        this._clearBtn = null;
        this._scrollView = null;
        this._contentBox = null;
        this._settings = null;
        this._onAction = null;
    }

    _isLight() {
        return this._settings.color_scheme === St.SystemColorScheme.PREFER_LIGHT;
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

        const headerColor = light ? '#1e1e1e' : '#ffffff';
        this._headerIcon.set_gicon(createSvgIcon(HEADER_STACK_SVG, headerColor));
    }

    _rebuildContent(preserveFocus) {
        const prevItemId = preserveFocus && this._focusedIndex >= 0 && this._focusedIndex < this._cards.length
            ? this._cards[this._focusedIndex].itemId
            : null;
        const prevIndex = this._focusedIndex;

        this._contentBox.destroy_all_children();
        this._cards = [];
        this._focusedIndex = -1;

        const {pinned, recent} = this._payload;
        const hasRecent = recent.length > 0;
        this._clearBtn.reactive = hasRecent;
        if (hasRecent) {
            this._clearBtn.remove_style_pseudo_class('insensitive');
            this._clearBtn.remove_style_class_name('disabled');
        } else {
            this._clearBtn.add_style_pseudo_class('insensitive');
            this._clearBtn.add_style_class_name('disabled');
        }

        if (pinned.length === 0 && recent.length === 0) {
            const empty = new St.Label({
                text: '剪贴板为空',
                style_class: 'koe-clip-empty',
                x_expand: true,
                x_align: Clutter.ActorAlign.CENTER,
                y_align: Clutter.ActorAlign.CENTER,
            });
            this._contentBox.add_child(empty);
            return;
        }

        if (pinned.length > 0) {
            this._contentBox.add_child(new St.Label({
                text: '已固定',
                style_class: 'koe-clip-section-title',
                x_align: Clutter.ActorAlign.START,
            }));
            for (const item of pinned)
                this._appendCard(item);
        }

        if (recent.length > 0) {
            this._contentBox.add_child(new St.Label({
                text: '最近',
                style_class: 'koe-clip-section-title',
                x_align: Clutter.ActorAlign.START,
            }));
            for (const item of recent)
                this._appendCard(item);
        }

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

    _appendCard(item) {
        const light = this._isLight();
        const itemId = Number(item.id);
        const pinned = Boolean(item.pinned);

        const card = new St.BoxLayout({
            orientation: Clutter.Orientation.HORIZONTAL,
            style_class: pinned ? 'koe-clip-card pinned' : 'koe-clip-card',
            x_expand: true,
            reactive: true,
            track_hover: true,
        });

        const bodyContent = item.kind === 'image'
            ? this._buildImagePreview(item)
            : this._buildTextPreview(item.preview ?? '');

        const bodyBtn = new St.Button({
            style_class: 'koe-clip-card-body',
            x_expand: true,
            y_expand: true,
            x_align: Clutter.ActorAlign.FILL,
            y_align: Clutter.ActorAlign.FILL,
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

        const pinColor = pinned
            ? (light ? '#3584e4' : '#78aeed')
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

        actions.add_child(pinBtn);
        actions.add_child(deleteBtn);

        card.add_child(bodyBtn);
        card.add_child(actions);

        this._contentBox.add_child(card);
        this._cards.push({actor: card, itemId});
    }

    _buildTextPreview(preview) {
        const label = new St.Label({
            text: preview,
            style_class: 'koe-clip-card-text',
            x_expand: true,
            y_align: Clutter.ActorAlign.CENTER,
        });
        const ct = label.clutter_text;
        ct.line_wrap = true;
        ct.line_wrap_mode = Pango.WrapMode.WORD_CHAR;
        ct.ellipsize = Pango.EllipsizeMode.END;
        ct.single_line_mode = false;
        return label;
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

    _onCapturedEvent(event) {
        if (this._destroyed || !this._visible)
            return Clutter.EVENT_PROPAGATE;

        const type = event.type();
        if (type === Clutter.EventType.BUTTON_PRESS) {
            const [evX, evY] = event.get_coords();
            const [posX, posY] = this._container.get_transformed_position();
            const [width, height] = this._container.get_transformed_size();
            const inside =
                evX >= posX && evX <= posX + width &&
                evY >= posY && evY <= posY + height;
            if (!inside) {
                this.hide(true);
                return Clutter.EVENT_STOP;
            }
            return Clutter.EVENT_PROPAGATE;
        }

        if (type === Clutter.EventType.KEY_PRESS) {
            const symbol = event.get_key_symbol();
            if (symbol === Clutter.KEY_Escape) {
                this.hide(true);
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
        }

        return Clutter.EVENT_PROPAGATE;
    }

    _emitAction(action, itemId) {
        if (this._destroyed || !this._onAction)
            return;
        this._onAction(action, itemId);
    }

    _disconnectCapturedEvent() {
        if (this._capturedEventId !== 0) {
            global.stage.disconnect(this._capturedEventId);
            this._capturedEventId = 0;
        }
    }

    _popModal() {
        if (!this._grab)
            return;
        const grab = this._grab;
        this._grab = null;
        Main.popModal(grab);
    }
}
