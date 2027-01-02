import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Meta from 'gi://Meta';

import {canRestore, protectedFormat, textMime} from './voiceClip.js';
import {projectHint} from './projectHint.js';
import {FileShelf, fileMime, restoreFile} from './voiceFiles.js';
import {VoicePreview} from './voicePreview.js';
import {VoiceNotes} from './voiceNotes.js';
import {ClipboardOverlayPopup} from './clipboardPopup.js';

export const DEFAULT_SERVICE_NAME = 'org.silverkurali.Koe.ClipboardBridge';
export const DEFAULT_OBJECT_PATH = '/org/silverkurali/Koe/ClipboardBridge';
export const DEFAULT_INTERFACE_NAME = 'org.silverkurali.Koe.ClipboardBridge';
export const DEFAULT_POPUP_WM_CLASS = 'org.silverkurali.KoeCopyLite';
export const DEFAULT_POPUP_TITLE = 'KOE-CopyLite';

const MAX_CLIPBOARD_BYTES = 10 * 1024 * 1024;
const MAX_READ_BYTES = MAX_CLIPBOARD_BYTES + 1;
const PASTE_DELAY_FOCUSED_MS = 20;
const PASTE_DELAY_ACTIVATE_MS = 70;

const TERMINAL_WM_CLASSES = new Set([
    'org.gnome.ptyxis',
    'ptyxis',
    'org.gnome.terminal',
    'gnome-terminal',
    'gnome-terminal-server',
    'alacritty',
    'kitty',
    'foot',
    'footclient',
    'wezterm',
    'org.wezfurlong.wezterm',
    'ghostty',
    'com.mitchellh.ghostty',
    'konsole',
    'org.kde.konsole',
    'tilix',
    'com.gexperts.tilix',
]);

export function isTerminalWmClass(wmClass) {
    if (!wmClass)
        return false;
    return TERMINAL_WM_CLASSES.has(String(wmClass).trim().toLowerCase());
}

function buildInterfaceXml(interfaceName) {
    return `
<node>
  <interface name="${interfaceName}">
    <method name="CurrentProject">
      <arg type="s" direction="out" name="project"/>
      <arg type="s" direction="out" name="module"/>
    </method>
    <method name="CopyDictation">
      <arg type="s" direction="in" name="text"/>
      <arg type="b" direction="out" name="accepted"/>
    </method>
    <method name="SelectVoiceCompanion">
      <arg type="s" direction="in" name="id"/>
      <arg type="b" direction="out" name="accepted"/>
    </method>
    <property name="VoiceCompanion" type="s" access="read"/>
    <method name="PreviewSelection">
      <arg type="s" direction="in" name="payload"/>
      <arg type="b" direction="out" name="accepted"/>
    </method>
    <method name="HoldDictation">
      <arg type="s" direction="in" name="payload"/>
      <arg type="b" direction="out" name="accepted"/>
    </method>
    <method name="PreviewDictation">
      <arg type="s" direction="in" name="payload"/>
      <arg type="b" direction="out" name="accepted"/>
    </method>
    <method name="GetClipboardFormats">
      <arg type="as" direction="out" name="mime_types"/>
    </method>
    <method name="ReadClipboard">
      <arg type="s" direction="in" name="mime"/>
      <arg type="ay" direction="out" name="bytes"/>
    </method>
    <method name="SetClipboard">
      <arg type="s" direction="in" name="mime"/>
      <arg type="ay" direction="in" name="bytes"/>
    </method>
    <method name="SetConfig">
      <arg type="b" direction="in" name="enabled"/>
    </method>
    <method name="GetPlacementSnapshot">
      <arg type="i" direction="out" name="focused_x"/>
      <arg type="i" direction="out" name="focused_y"/>
      <arg type="i" direction="out" name="focused_w"/>
      <arg type="i" direction="out" name="focused_h"/>
      <arg type="b" direction="out" name="has_focused"/>
      <arg type="i" direction="out" name="ptr_x"/>
      <arg type="i" direction="out" name="ptr_y"/>
      <arg type="i" direction="out" name="wa_x"/>
      <arg type="i" direction="out" name="wa_y"/>
      <arg type="i" direction="out" name="wa_w"/>
      <arg type="i" direction="out" name="wa_h"/>
    </method>
    <method name="PositionPopup">
      <arg type="i" direction="in" name="x"/>
      <arg type="i" direction="in" name="y"/>
    </method>
    <method name="ActivatePreviousWindow">
      <arg type="b" direction="out" name="activated"/>
      <arg type="b" direction="out" name="is_terminal"/>
    </method>
    <method name="PasteToPrevious">
      <arg type="b" direction="in" name="is_terminal"/>
      <arg type="b" direction="out" name="scheduled"/>
    </method>
    <method name="ShowNativePopup">
      <arg type="i" direction="in" name="x"/>
      <arg type="i" direction="in" name="y"/>
      <arg type="s" direction="in" name="items_json"/>
    </method>
    <method name="HideNativePopup">
    </method>
    <method name="UpdateNativePopup">
      <arg type="s" direction="in" name="items_json"/>
    </method>
    <method name="IsNativePopupVisible">
      <arg type="b" direction="out" name="visible"/>
    </method>
    <signal name="ClipboardChanged">
      <arg type="as" name="mime_types"/>
    </signal>
    <signal name="PopupAction">
      <arg type="s" name="action"/>
      <arg type="x" name="item_id"/>
    </signal>
  </interface>
</node>`;
}

function matchesPopupWindow(win, popupWmClass, popupTitle) {
    if (!win)
        return false;
    const title = win.get_title?.() ?? '';
    if (popupTitle && title !== popupTitle)
        return false;
    const wmClass = win.get_wm_class?.() ?? '';
    if (!popupWmClass)
        return true;
    return wmClass.toLowerCase() === popupWmClass.toLowerCase();
}

function isWindowAlive(win) {
    if (!win)
        return false;
    try {
        return global.display.list_all_windows().includes(win);
    } catch {
        return false;
    }
}

export class ClipboardBridge {
    constructor({
        serviceName = DEFAULT_SERVICE_NAME,
        objectPath = DEFAULT_OBJECT_PATH,
        interfaceName = DEFAULT_INTERFACE_NAME,
        popupWmClass = DEFAULT_POPUP_WM_CLASS,
        popupTitle = DEFAULT_POPUP_TITLE,
        onClipboardChanged = null,
        picker,
    } = {}) {
        this.picker = picker;
        this._serviceName = serviceName;
        this._objectPath = objectPath;
        this._interfaceName = interfaceName;
        this._popupWmClass = popupWmClass;
        this._popupTitle = popupTitle;
        this._onClipboardChanged = onClipboardChanged;

        this._enabled = false;
        this._destroyed = false;

        this._selection = null;
        this._selectionChangedId = 0;
        this._focusWindowId = 0;
        this._windowCreatedId = 0;
        this._windowMapId = 0;

        this._prevWindow = null;
        this._prevWindowUnmanagedId = 0;
        this._pendingPosition = null;
        this._windowWatchers = new Map();

        this.clipSerial = 0;
        this.clipChangedUs = GLib.get_real_time();
        this.primarySerial = 0;
        this.primaryChangedUs = this.clipChangedUs;
        this.focusChangedUs = 0;
        this.lastRecordingUs = 0;
        this.recording = false;
        this.voiceEnabled = true;
        this.preview = null;
        this.notes = new VoiceNotes(text => this._recallNote(text), this.picker.buddy);
        this._restoreVoice = null;
        this._ownSources = new WeakSet();
        this._cancellables = new Set();
        this._pasteTimeoutId = 0;
        this._positionIdleId = 0;
        this._virtualKeyboard = null;

        this._dbusImpl = null;
        this._busOwnerId = 0;
        this._nativePopup = null;
        this._files = new FileShelf();
        this._filePasteTarget = null;
    }

    enable({enabled = true} = {}) {
        if (!this._destroyed && this._dbusImpl) {
            this.setConfig({enabled});
            return;
        }
        this._destroyed = false;
        this._enabled = Boolean(enabled);

        this._exportDbus();
        this._connectSelection();
        this._connectDisplaySignals();

        const currentFocus = global.display.get_focus_window();
        if (currentFocus && !matchesPopupWindow(currentFocus, this._popupWmClass, this._popupTitle))
            this._setPrevWindow(currentFocus);

        this._ensureVirtualKeyboard();
    }

    setConfig({enabled} = {}) {
        if (this._destroyed)
            return;
        this._enabled = Boolean(enabled);
        if (!this._enabled) {
            this._files.clear();
            this._filePasteTarget = null;
            this._nativePopup?.refreshFiles();
        }
    }

    updateVoiceState({voiceEnabled, state, autoSubmit, capsulePosition}) {
        this._noteOptions = {auto_submit: !!autoSubmit, top: capsulePosition === 'top-center'};
        const recording = state === 'connecting' || state === 'recording';
        if (recording && !this.recording)
            this.lastRecordingUs = GLib.get_real_time();
        this.recording = recording;
        this.voiceEnabled = voiceEnabled;
        if (recording || !voiceEnabled)
            this.preview?.close(false);
    }

    /**
     * Strictly synchronous cleanup invoked on extension disable (including screen lock).
     */
    destroy() {
        if (this._destroyed)
            return;
        this.preview?.close(false);
        this.notes.clear();
        this._files.clear();
        this._filePasteTarget = null;
        this._restoreVoice?.();
        this._destroyed = true;
        this._enabled = false;

        this._clearTimers();
        this._cancelPendingReads();
        this._disconnectSignals();
        this._nativePopup?.destroy();
        this._nativePopup = null;
        this._clearPrevWindow();
        this._clearWindowWatchers();
        this._unexportDbus();

        this._pendingPosition = null;
        this._virtualKeyboard = null;
        this._selection = null;
    }

    previousFilePaths(stopped) {
        return this._enabled ? this._files.pathsBefore(stopped) : [];
    }

    getClipboardFormats(source = 'clipboard') {
        if (this._destroyed)
            return [];
        if (!this._selection)
            this._selection = global.display.get_selection();
        const type = source === 'selection'
            ? Meta.SelectionType.SELECTION_PRIMARY : Meta.SelectionType.SELECTION_CLIPBOARD;
        return this._selection.get_mimetypes(type) ?? [];
    }

    readClipboard(mime, source = 'clipboard') {
        return new Promise((resolve, reject) => {
            this._readClipboardBytes(mime, (err, gbytes) => {
                if (err) {
                    reject(err);
                    return;
                }
                resolve(gbytes.toArray());
            }, source);
        });
    }

    isTerminal(win) {
        return isTerminalWmClass(win?.get_wm_class());
    }

    setClipboard(mime, bytes) {
        if (this._destroyed || typeof mime !== 'string' || mime.length === 0)
            return;
        if (!this._selection)
            this._selection = global.display.get_selection();
        const u8 = bytes instanceof Uint8Array ? bytes : Uint8Array.from(bytes ?? []);
        const gbytes = GLib.Bytes.new(u8);
        const source = Meta.SelectionSourceMemory.new(mime, gbytes);
        this._ownSources.add(source);
        this._selection.set_owner(Meta.SelectionType.SELECTION_CLIPBOARD, source);
    }

    // Preserve text/image or the exact native copied-file offer. A newer
    // clipboard owner always wins, including during the restore delay.
    async commitVoiceText(text, target, paste) {
        const bytes = new TextEncoder().encode(text);
        const utf8 = 'text/plain;charset=utf-8';
        if (!paste) {
            this.setClipboard(utf8, bytes);
            return true;
        }
        const serial = this.clipSerial;
        const preview = this.preview;
        const formats = this.getClipboardFormats();
        const files = restoreFile(preview?.model, this);
        if (!files && !canRestore(formats))
            return false;
        const mime = files?.mime ?? formats.find(m => m.startsWith('image/')) ??
            textMime(formats);
        const previous = files?.bytes ?? (mime ? await this.readClipboard(mime) : null);
        if (this._destroyed || this.clipSerial !== serial || !preview || this.preview !== preview ||
            !target || global.display.get_focus_window() !== target || !this._ensureVirtualKeyboard())
            return false;
        this.setClipboard(utf8, bytes);
        const ours = this.clipSerial;
        const restore = () => {
            this._restoreVoice = null;
            if (this.clipSerial === ours) {
                if (previous)
                    this.setClipboard(mime, previous);
                else
                    // Mutter can resurrect the last storable offer after unset_owner().
                    // Keep an empty offer instead of leaving the full sentence behind.
                    this.setClipboard(utf8, new Uint8Array());
            }
            return GLib.SOURCE_REMOVE;
        };
        const timer = GLib.timeout_add(GLib.PRIORITY_DEFAULT, 350, restore);
        this._restoreVoice = () => {
            GLib.Source.remove(timer);
            restore();
        };
        // The Wayland client must receive the new offer before the key event.
        return new Promise(resolve => {
            preview._after(60, () => {
                if (this.clipSerial !== ours || global.display.get_focus_window() !== target) {
                    resolve(false);
                    return;
                }
                resolve(this._pasteKeys(this.isTerminal(target)));
            });
        });
    }

    getPlacementSnapshot() {
        if (this._destroyed)
            return [0, 0, 0, 0, false, 0, 0, 0, 0, 1920, 1080];
        const focused = global.display.get_focus_window();
        const hasFocused = Boolean(
            focused && !matchesPopupWindow(focused, this._popupWmClass, this._popupTitle)
        );
        if (hasFocused)
            this._setPrevWindow(focused);

        const focusedRect = hasFocused
            ? focused.get_frame_rect()
            : {x: 0, y: 0, width: 0, height: 0};
        const [ptrX, ptrY] = global.get_pointer();

        let monitorIdx;
        if (hasFocused)
            monitorIdx = global.display.get_monitor_index_for_rect(focusedRect);
        else
            monitorIdx = global.display.get_current_monitor();
        if (monitorIdx < 0)
            monitorIdx = global.display.get_primary_monitor();

        const workspace = global.workspace_manager.get_active_workspace();
        const workArea = workspace.get_work_area_for_monitor(monitorIdx);

        return [
            focusedRect.x,
            focusedRect.y,
            focusedRect.width,
            focusedRect.height,
            hasFocused,
            ptrX,
            ptrY,
            workArea.x,
            workArea.y,
            workArea.width,
            workArea.height,
        ];
    }

    positionPopupWindow(x, y) {
        if (this._destroyed)
            return;
        const target = {x: Math.trunc(x), y: Math.trunc(y)};
        this._pendingPosition = target;

        if (this._positionIdleId !== 0) {
            GLib.Source.remove(this._positionIdleId);
            this._positionIdleId = 0;
        }

        for (const win of global.display.list_all_windows()) {
            if (matchesPopupWindow(win, this._popupWmClass, this._popupTitle)) {
                win.move_frame(false, target.x, target.y);
                break;
            }
        }
    }

    activatePreviousWindow() {
        if (this._destroyed)
            return {activated: false, isTerminal: false};
        const win = this._prevWindow;
        if (!win || !isWindowAlive(win)) {
            this._clearPrevWindow();
            return {activated: false, isTerminal: false};
        }
        if (global.display.get_focus_window() !== win)
            win.activate(global.get_current_time());
        return {
            activated: true,
            isTerminal: isTerminalWmClass(win.get_wm_class?.() ?? ''),
        };
    }

    pasteViaVirtualKeyboard(isTerminal) {
        if (this._destroyed)
            return false;

        const targetWin = this._prevWindow;
        if (!targetWin || !isWindowAlive(targetWin)) {
            this._clearPrevWindow();
            return false;
        }

        this._ensureVirtualKeyboard();

        const alreadyFocused = global.display.get_focus_window() === targetWin;
        if (!alreadyFocused)
            targetWin.activate(global.get_current_time());

        if (this._pasteTimeoutId !== 0) {
            GLib.Source.remove(this._pasteTimeoutId);
            this._pasteTimeoutId = 0;
        }

        const useShift = Boolean(isTerminal);
        const delayMs = alreadyFocused ? PASTE_DELAY_FOCUSED_MS : PASTE_DELAY_ACTIVATE_MS;
        this._pasteTimeoutId = GLib.timeout_add(GLib.PRIORITY_DEFAULT, delayMs, () => {
            this._pasteTimeoutId = 0;
            if (this._destroyed || !isWindowAlive(targetWin))
                return GLib.SOURCE_REMOVE;
            this._emitPasteChord(useShift);
            return GLib.SOURCE_REMOVE;
        });

        return true;
    }

    showNativePopup(x, y, itemsJson) {
        if (this._destroyed || this.preview)
            return;
        let payload;
        try {
            payload = JSON.parse(itemsJson);
        } catch (err) {
            console.error(`[KOE-CopyLite] Invalid JSON in ShowNativePopup: ${err?.message ?? err}`);
            return;
        }
        const focused = global.display.get_focus_window();
        if (focused && !matchesPopupWindow(focused, this._popupWmClass, this._popupTitle))
            this._setPrevWindow(focused);
        this._filePasteTarget = payload?.file_auto_paste === true ? focused : null;
        const currentFiles = this._enabled && this._files.current(this.clipSerial);
        this._ensureNativePopup().show(x, y, payload, currentFiles);
    }

    hideNativePopup() {
        this._nativePopup?.hide(false);
    }

    updateNativePopup(itemsJson) {
        if (this._destroyed || !this._nativePopup)
            return;
        let payload;
        try {
            payload = JSON.parse(itemsJson);
        } catch (err) {
            console.error(`[KOE-CopyLite] Invalid JSON in UpdateNativePopup: ${err?.message ?? err}`);
            return;
        }
        if (payload?.file_auto_paste !== true)
            this._filePasteTarget = null;
        this._nativePopup.update(payload);
    }

    isNativePopupVisible() {
        return Boolean(this._nativePopup?.isVisible());
    }

    _ensureNativePopup() {
        if (!this._nativePopup) {
            this._nativePopup = new ClipboardOverlayPopup({
                onAction: (action, itemId) => this._handlePopupAction(action, itemId),
                fileItems: () => this._files.items,
            });
        }
        return this._nativePopup;
    }

    _handlePopupAction(action, itemId) {
        if (this._destroyed)
            return;
        if (action === 'clear_files' || action === 'clear_unpinned') {
            this._files.clear();
            this._nativePopup?.refreshFiles();
            if (action === 'clear_files')
                return;
        }
        if (itemId < 0) {
            const files = this._files.get(itemId);
            if (!files || !this._enabled)
                return;
            if (action === 'activate')
                this._copyFiles(files);
            else if (action === 'delete') {
                this._files.remove(itemId);
                this._nativePopup?.refreshFiles();
            }
            return;
        }
        if (action === 'activate' && this._nativePopup?.isVisible())
            this._nativePopup.hide(false);
        this._emitSignal(
            'PopupAction',
            new GLib.Variant('(sx)', [String(action), Number(itemId) || 0])
        );
    }

    _copyFiles(files) {
        const target = this._filePasteTarget;
        this._filePasteTarget = null;
        this.setClipboard(files.mime, files.bytes);
        // Other applications may attach or send files immediately. Only paste
        // into the original Files window, if neither focus nor owner changed.
        if (!target || target !== global.display.get_focus_window() ||
            !/^(?:org\.gnome\.)?nautilus$/i.test(target.get_wm_class() ?? ''))
            return;
        const serial = this.clipSerial;
        if (this._pasteTimeoutId)
            GLib.Source.remove(this._pasteTimeoutId);
        this._pasteTimeoutId = GLib.timeout_add(GLib.PRIORITY_DEFAULT, 80, () => {
            this._pasteTimeoutId = 0;
            if (!this._destroyed && this._enabled && serial === this.clipSerial &&
                target === global.display.get_focus_window() && !this.preview && !this.isNativePopupVisible())
                this._pasteKeys(false);
            return GLib.SOURCE_REMOVE;
        });
    }

    _connectSelection() {
        this._selection = global.display.get_selection();
        this._selectionChangedId = this._selection.connect(
            'owner-changed',
            (_selection, selectionType, source) => {
                if (this._destroyed)
                    return;
                if (selectionType === Meta.SelectionType.SELECTION_PRIMARY) {
                    // Track freshness only. Never forward or read primary content here.
                    this.primarySerial++;
                    this.primaryChangedUs = GLib.get_real_time();
                    return;
                }
                if (selectionType !== Meta.SelectionType.SELECTION_CLIPBOARD)
                    return;
                this.clipSerial++;
                this.clipChangedUs = GLib.get_real_time();
                if (!this._enabled || (source && this._ownSources.has(source)))
                    return;

                const mimes = this._selection.get_mimetypes(
                    Meta.SelectionType.SELECTION_CLIPBOARD
                ) ?? [];
                if (mimes.length === 0)
                    return;
                if (fileMime(mimes)) {
                    this._files.capture(this).then(added => {
                        if (added && !this._destroyed && this._enabled)
                            this._nativePopup?.refreshFiles();
                    }).catch(() => {});
                }
                this._onClipboardChanged?.(mimes);
                this._emitSignal('ClipboardChanged', new GLib.Variant('(as)', [mimes]));
            }
        );
    }

    _connectDisplaySignals() {
        this._focusWindowId = global.display.connect('notify::focus-window', () => {
            this.focusChangedUs = GLib.get_real_time();
            if (this._destroyed)
                return;
            const win = global.display.get_focus_window();
            if (win && !matchesPopupWindow(win, this._popupWmClass, this._popupTitle))
                this._setPrevWindow(win);
        });

        this._windowCreatedId = global.display.connect('window-created', (_display, win) => {
            if (this._destroyed || !this._pendingPosition)
                return;
            this._watchWindowForPosition(win);
        });

        this._windowMapId = global.window_manager.connect('map', (_wm, actor) => {
            if (this._destroyed || !this._pendingPosition)
                return;
            const win = actor?.meta_window;
            if (!matchesPopupWindow(win, this._popupWmClass, this._popupTitle))
                return;

            const pending = this._pendingPosition;
            win.move_frame(false, pending.x, pending.y);

            if (this._positionIdleId !== 0)
                GLib.Source.remove(this._positionIdleId);
            this._positionIdleId = GLib.idle_add(GLib.PRIORITY_DEFAULT, () => {
                this._positionIdleId = 0;
                if (!this._destroyed && this._pendingPosition === pending && isWindowAlive(win)) {
                    win.move_frame(false, pending.x, pending.y);
                    this._pendingPosition = null;
                }
                return GLib.SOURCE_REMOVE;
            });
        });
    }

    _watchWindowForPosition(win) {
        if (!win)
            return;

        const applyIfMatching = () => {
            if (this._destroyed || !this._pendingPosition)
                return false;
            if (!matchesPopupWindow(win, this._popupWmClass, this._popupTitle))
                return false;
            win.move_frame(false, this._pendingPosition.x, this._pendingPosition.y);
            return true;
        };

        if (applyIfMatching())
            return;
        if (this._windowWatchers.has(win))
            return;

        const detach = () => {
            const ids = this._windowWatchers.get(win);
            if (!ids)
                return;
            this._windowWatchers.delete(win);
            for (const id of ids) {
                try {
                    win.disconnect(id);
                } catch {
                    // Window may already be finalized.
                }
            }
        };

        const ids = [
            win.connect('notify::title', () => {
                if (applyIfMatching())
                    detach();
            }),
            win.connect('notify::wm-class', () => {
                if (applyIfMatching())
                    detach();
            }),
            win.connect('shown', () => {
                if (applyIfMatching())
                    detach();
            }),
            win.connect('unmanaged', detach),
        ];
        this._windowWatchers.set(win, ids);
    }

    _setPrevWindow(win) {
        if (this._prevWindow === win)
            return;
        this._clearPrevWindow();
        this._prevWindow = win;
        this._prevWindowUnmanagedId = win.connect('unmanaged', () => {
            if (this._prevWindow === win) {
                this._prevWindow = null;
                this._prevWindowUnmanagedId = 0;
            }
        });
    }

    _clearPrevWindow() {
        if (this._prevWindow && this._prevWindowUnmanagedId !== 0) {
            try {
                this._prevWindow.disconnect(this._prevWindowUnmanagedId);
            } catch {
                // Window may already be finalized.
            }
        }
        this._prevWindow = null;
        this._prevWindowUnmanagedId = 0;
    }

    _clearWindowWatchers() {
        for (const [win, ids] of this._windowWatchers.entries()) {
            for (const id of ids) {
                try {
                    win.disconnect(id);
                } catch {
                    // Window may already be finalized.
                }
            }
        }
        this._windowWatchers.clear();
    }

    _readClipboardBytes(mime, done, source = 'clipboard') {
        if (this._destroyed) {
            done(new Error('bridge destroyed'), null);
            return;
        }
        const formats = this.getClipboardFormats(source);
        // Recheck the live owner too. A pending history read can outlive the
        // original offer. The app checks the value-bearing KDE hint separately.
        if (formats.some(m => protectedFormat(m) && m.toLowerCase() !== 'x-kde-passwordmanagerhint')) {
            done(new Error('protected clipboard offer'), null);
            return;
        }
        if (!formats.includes(mime)) {
            done(new Error(`MIME type not offered: ${mime}`), null);
            return;
        }

        const outStream = Gio.MemoryOutputStream.new_resizable();
        const cancellable = new Gio.Cancellable();
        this._cancellables.add(cancellable);

        this._selection.transfer_async(
            source === 'selection' ? Meta.SelectionType.SELECTION_PRIMARY : Meta.SelectionType.SELECTION_CLIPBOARD,
            mime,
            source === 'selection' ? 1024 * 1024 + 1 :
                /copied-files|^text\/uri-list/i.test(mime) ? 256 * 1024 + 1 : MAX_READ_BYTES,
            outStream,
            cancellable,
            (sel, res) => {
                this._cancellables.delete(cancellable);
                try {
                    sel.transfer_finish(res);
                } catch (err) {
                    try {
                        outStream.close(null);
                    } catch {
                        // Ignore close errors after cancelled/failed transfer.
                    }
                    done(err, null);
                    return;
                }

                try {
                    outStream.close(null);
                } catch (err) {
                    done(err, null);
                    return;
                }

                if (this._destroyed || cancellable.is_cancelled()) {
                    done(new Error('clipboard read cancelled'), null);
                    return;
                }

                const gbytes = outStream.steal_as_bytes();
                if (gbytes.get_size() > MAX_CLIPBOARD_BYTES) {
                    done(new Error('clipboard payload exceeds 10 MiB limit'), null);
                    return;
                }
                done(null, gbytes);
            }
        );
    }

    _ensureVirtualKeyboard() {
        if (this._virtualKeyboard || this._destroyed)
            return this._virtualKeyboard;
        try {
            const seat = global.stage.context.get_backend().get_default_seat();
            this._virtualKeyboard = seat.create_virtual_device(
                Clutter.InputDeviceType.KEYBOARD_DEVICE
            );
        } catch (err) {
            console.error(`[KOE-CopyLite] Failed to create virtual keyboard: ${err?.message ?? err}`);
            this._virtualKeyboard = null;
        }
        return this._virtualKeyboard;
    }

    // Reverse-mapping key symbols through the current layout can lose the
    // chord. Use the Linux keyboard codes for Ctrl, Shift and V.
    _pasteKeys(useShift) {
        const kb = this._ensureVirtualKeyboard();
        if (!kb)
            return false;
        const keys = useShift ? [29, 42, 47] : [29, 47];
        try {
            for (const code of keys)
                kb.notify_key(GLib.get_monotonic_time(), code, Clutter.KeyState.PRESSED);
        } finally {
            for (const code of keys.reverse())
                kb.notify_key(GLib.get_monotonic_time(), code, Clutter.KeyState.RELEASED);
        }
        return true;
    }

    _emitPasteChord(useShift) {
        const kb = this._ensureVirtualKeyboard();
        if (!kb)
            return;
        const press = keyval => kb.notify_keyval(GLib.get_monotonic_time(), keyval, Clutter.KeyState.PRESSED);
        const release = keyval => kb.notify_keyval(GLib.get_monotonic_time(), keyval, Clutter.KeyState.RELEASED);

        press(Clutter.KEY_Control_L);
        try {
            if (useShift) {
                press(Clutter.KEY_Shift_L);
                try {
                    press(Clutter.KEY_V);
                    release(Clutter.KEY_V);
                } finally {
                    release(Clutter.KEY_Shift_L);
                }
            } else {
                press(Clutter.KEY_v);
                release(Clutter.KEY_v);
            }
        } finally {
            release(Clutter.KEY_Control_L);
        }
    }

    // The preview client and the existing Shell service are different connections
    // in one Koe process. Do not display prompts from other desktop clients.
    async _fromKoe(invocation) {
        const processId = async name => {
            const result = await Gio.DBus.session.call(
                'org.freedesktop.DBus', '/org/freedesktop/DBus', 'org.freedesktop.DBus',
                'GetConnectionUnixProcessID', new GLib.Variant('(s)', [name]),
                new GLib.VariantType('(u)'), Gio.DBusCallFlags.NONE, 1500, null);
            return result.deepUnpack()[0];
        };
        const [caller, koe] = await Promise.all([
            processId(invocation.get_sender()), processId('org.silverkurali.Koe.Shell'),
        ]);
        return caller === koe;
    }

    async _previewDictation(json, invocation, hold = false, selection = false) {
        if (!await this._fromKoe(invocation) || this._destroyed || this.preview || !this.voiceEnabled ||
            this.isNativePopupVisible() || this._restoreVoice) {
            invocation.return_value(new GLib.Variant('(b)', [false]));
            return;
        }
        this.picker.dismiss();
        const payload = JSON.parse(json);
        if (selection !== Boolean(payload[0].sources?.includes('selection')))
            throw new Error('Mismatched selection request');
        if (selection)
            hold = payload[0].hold === true;
        const preview = new VoicePreview(this, payload, accepted => {
            this.preview = null;
            invocation.return_value(new GLib.Variant('(b)', [accepted]));
        }, hold ? 'hold' : 'insert');
        this.preview = preview;
        // The previous recognition can finish after a new recording has begun.
        if (this.lastRecordingUs > preview.options.stopped_us ||
            (!hold && preview.options.auto_submit &&
            (!preview.target || this.focusChangedUs > preview.options.stopped_us))) {
            preview.close(false);
            return;
        }
        await preview.show().catch(() => preview.close(false));
    }

    _recallNote(text) {
        if (this._destroyed || this.preview || this.recording || this._restoreVoice ||
            this.isNativePopupVisible() || !this._noteOptions)
            return;
        const payload = [{parts: [text], commands: []}, this._noteOptions, []];
        const preview = new VoicePreview(this, payload, () => {
            this.preview = null;
        }, 'recall');
        this.preview = preview;
        preview.show().catch(() => preview.close(false));
    }

    _exportDbus() {
        const self = this;
        const handler = {
            get VoiceCompanion() {
                return self.picker.selected.id;
            },
            CurrentProjectAsync(_args, invocation) {
                const win = global.display.focus_window;
                const reply = hint => invocation.return_value(new GLib.Variant('(ss)', hint));
                self._fromKoe(invocation).then(ok => {
                    if (!ok || self._destroyed || !win || win !== global.display.focus_window)
                        return reply(['', '']);
                    return reply(projectHint(win.get_wm_class(), win.get_title()));
                }).catch(() => reply(['', '']));
            },
            // Copy-only dictation must not change PRIMARY, activate a window or
            // synthesize keys. History may be disabled independently of voice.
            CopyDictationAsync([text], invocation) {
                const serial = self.clipSerial;
                const expires = GLib.get_monotonic_time() + 1_500_000;
                const reply = ok => invocation.return_value(new GLib.Variant('(b)', [ok]));
                self._fromKoe(invocation).then(ok => {
                    if (!ok || self._destroyed || !text || self.clipSerial !== serial ||
                        GLib.get_monotonic_time() >= expires || text.length > MAX_CLIPBOARD_BYTES)
                        return false;
                    const bytes = new TextEncoder().encode(text);
                    if (bytes.length > MAX_CLIPBOARD_BYTES)
                        return false;
                    self.setClipboard('text/plain;charset=utf-8', bytes);
                    return true;
                }).then(reply, () => reply(false));
            },
            SelectVoiceCompanionAsync([id], invocation) {
                self._fromKoe(invocation).then(ok => {
                    const accepted = ok && !self._destroyed && !self.preview && !self.recording &&
                        !self.isNativePopupVisible() && self.picker.select(id);
                    invocation.return_value(new GLib.Variant('(b)', [accepted]));
                }).catch(() => invocation.return_value(new GLib.Variant('(b)', [false])));
            },
            PreviewSelectionAsync([json], invocation) {
                self._previewDictation(json, invocation, false, true).catch(() =>
                    invocation.return_value(new GLib.Variant('(b)', [false])));
            },
            HoldDictationAsync([json], invocation) {
                self._previewDictation(json, invocation, true).catch(() =>
                    invocation.return_value(new GLib.Variant('(b)', [false])));
            },
            PreviewDictationAsync([json], invocation) {
                self._previewDictation(json, invocation).catch(() =>
                    invocation.return_value(new GLib.Variant('(b)', [false])));
            },
            GetClipboardFormats() {
                return self.getClipboardFormats();
            },
            ReadClipboardAsync([mime], invocation) {
                self._readClipboardBytes(mime, (err, gbytes) => {
                    if (err) {
                        invocation.return_dbus_error(
                            `${self._interfaceName}.ReadError`,
                            err.message ?? String(err)
                        );
                        return;
                    }
                    const byteVariant = GLib.Variant.new_from_bytes(
                        new GLib.VariantType('ay'),
                        gbytes,
                        true
                    );
                    invocation.return_value(GLib.Variant.new_tuple([byteVariant]));
                });
            },
            SetClipboard(mime, bytes) {
                self.setClipboard(mime, bytes);
            },
            SetConfig(enabled) {
                self.setConfig({enabled});
            },
            GetPlacementSnapshot() {
                return self.getPlacementSnapshot();
            },
            PositionPopup(x, y) {
                self.positionPopupWindow(x, y);
            },
            ActivatePreviousWindow() {
                const {activated, isTerminal} = self.activatePreviousWindow();
                return [activated, isTerminal];
            },
            PasteToPrevious(isTerminal) {
                return self.pasteViaVirtualKeyboard(isTerminal);
            },
            ShowNativePopup(x, y, itemsJson) {
                self.showNativePopup(x, y, itemsJson);
            },
            HideNativePopup() {
                self.hideNativePopup();
            },
            UpdateNativePopup(itemsJson) {
                self.updateNativePopup(itemsJson);
            },
            IsNativePopupVisible() {
                return self.isNativePopupVisible();
            },
        };

        this._dbusImpl = Gio.DBusExportedObject.wrapJSObject(
            buildInterfaceXml(this._interfaceName),
            handler
        );
        this._dbusImpl.export(Gio.DBus.session, this._objectPath);
        this.picker.onSelected = id =>
            this._dbusImpl?.emit_property_changed('VoiceCompanion', new GLib.Variant('s', id));

        this._busOwnerId = Gio.bus_own_name(
            Gio.BusType.SESSION,
            this._serviceName,
            Gio.BusNameOwnerFlags.ALLOW_REPLACEMENT | Gio.BusNameOwnerFlags.REPLACE,
            null,
            null,
            null
        );
    }

    _unexportDbus() {
        this.picker.onSelected = null;
        if (this._busOwnerId !== 0) {
            Gio.bus_unown_name(this._busOwnerId);
            this._busOwnerId = 0;
        }
        if (this._dbusImpl) {
            try {
                this._dbusImpl.unexport();
            } catch {
                // Ignore during teardown.
            }
            this._dbusImpl = null;
        }
    }

    _emitSignal(name, variant) {
        if (!this._dbusImpl || this._destroyed)
            return;
        this._dbusImpl.emit_signal(name, variant);
    }

    _cancelPendingReads() {
        for (const cancellable of this._cancellables)
            cancellable.cancel();
        this._cancellables.clear();
    }

    _clearTimers() {
        if (this._pasteTimeoutId !== 0) {
            GLib.Source.remove(this._pasteTimeoutId);
            this._pasteTimeoutId = 0;
        }
        if (this._positionIdleId !== 0) {
            GLib.Source.remove(this._positionIdleId);
            this._positionIdleId = 0;
        }
    }

    _disconnectSignals() {
        if (this._selection && this._selectionChangedId !== 0) {
            this._selection.disconnect(this._selectionChangedId);
            this._selectionChangedId = 0;
        }
        if (this._focusWindowId !== 0) {
            global.display.disconnect(this._focusWindowId);
            this._focusWindowId = 0;
        }
        if (this._windowCreatedId !== 0) {
            global.display.disconnect(this._windowCreatedId);
            this._windowCreatedId = 0;
        }
        if (this._windowMapId !== 0) {
            global.window_manager.disconnect(this._windowMapId);
            this._windowMapId = 0;
        }
    }
}
