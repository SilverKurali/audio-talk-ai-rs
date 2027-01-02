// Local file references only. This module never opens a file or resolves a path.
import {safeText} from './voiceClip.js';

const GNOME = 'x-special/gnome-copied-files';
const URIS = 'text/uri-list';
const privatePath = /(?:^|\/)(?:\.env(?:\..*)?|\.ssh|\.gnupg|\.aws|\.netrc|credentials(?:\.json)?|id_(?:rsa|dsa|ed25519|ecdsa)|[^/]*\.(?:key|pem|p12|pfx|kdbx))(?:\/|$)/i;

// Only these fixed messages are safe to expose in the preview.
export class FileOfferError extends Error {}

export function fileMime(formats) {
    if (formats.some(m => /passwordmanagerhint|sensitive|secret|cutselection|image\//i.test(m)))
        return null;
    return formats.find(m => m.toLowerCase() === GNOME) ??
        formats.find(m => m.toLowerCase() === URIS) ?? null;
}

function localPath(uri) {
    const match = /^file:\/\/(?:localhost)?(\/(?!\/)[^?#]*)$/i.exec(uri);
    if (!match || /%2f/i.test(uri))
        throw new FileOfferError('仅支持本地文件');
    // Decode once, leaving literal +, percent signs, spaces and Unicode untouched.
    const path = decodeURIComponent(match[1]);
    if (!safeText(path) || /[\x00-\x1f\x7f-\x9f\u2028\u2029\u202a-\u202e\u2066-\u2069]/u.test(path) ||
        /(?:^|\/)\.{1,2}(?:$|\/)/.test(path) || privatePath.test(path))
        throw new FileOfferError('已跳过敏感或异常路径');
    return path;
}

export function decodeFiles(mime, bytes) {
    if (fileMime([mime]) !== mime || !bytes?.length || bytes.length > 256 * 1024)
        throw new FileOfferError('文件清单不可用');
    const raw = new TextDecoder('utf-8', {fatal: true, ignoreBOM: true}).decode(bytes);
    const lines = raw.split(/\r?\n/);
    if (mime.toLowerCase() === GNOME && lines.shift() !== 'copy')
        throw new FileOfferError('剪切中的文件不参与插入');
    const uris = lines.filter(line => line && !(mime.toLowerCase() === URIS && line.startsWith('#')));
    if (!uris.length || uris.length > 64)
        throw new FileOfferError('一次请选择 1 到 64 个文件');
    const paths = uris.map(localPath);
    const names = paths.map(p => p.replace(/\/$/, '').split('/').pop() || '/');
    return {mime, bytes, paths, names};
}

export function fileOptions({paths, names}, separator = '\n') {
    const options = [
        {title: '完整路径', text: paths.join(separator)},
        {title: '文件名', text: names.join(separator)},
    ];
    if (paths.length > 1) {
        options.push({title: '文件清单', text: paths.map(p => '- ' + p).join('\n')});
        for (const [i, text] of paths.entries())
            options.push({title: '文件 ' + (i + 1), text});
    }
    return options;
}

export function restoreFile(model, bridge) {
    if (!model?.files || model.clipSerial !== bridge.clipSerial ||
        fileMime(bridge.getClipboardFormats()) !== model.files.mime)
        return null;
    return model.files;
}

// Keep preview and submission in sync. Never append a spoken period to a
// standalone path or to the final entry of a block of files.
export function fileDraft(draft, model) {
    if (!model?.files || draft.commands.length !== 1)
        return draft;
    const [before, after] = draft.parts;
    const [value] = model.values;
    if (value === draft.commands[0] || !model.options.some(o => o.text === value) ||
        !/^[\s。！？.!?]*$/.test(after))
        return draft;
    if (!before.trim())
        return {...draft, parts: ['', '']};
    if (value.includes('\n'))
        return {...draft, parts: [before.trimEnd() + '\n', '']};
    return draft;
}

// Negative IDs are private to the Shell and never sent to the SQLite store.
// Keep original copy offers, never file bytes or move instructions.
export class FileShelf {
    items = [];
    _nextId = -1;
    _generation = 0;

    clear() {
        this.items = [];
        this._generation++;
    }

    current(serial) {
        return this.items.length > 0 && this.items[0].serial === serial;
    }

    pathsBefore(stopped) {
        return this.items.filter(item => item.changed <= stopped)
            .flatMap(item => item.files.paths.slice().reverse()).slice(0, 12);
    }

    get(id) {
        return this.items.find(item => item.id === id)?.files;
    }

    remove(id) {
        this.items = this.items.filter(item => item.id !== id);
    }

    async capture(bridge) {
        const generation = ++this._generation;
        const serial = bridge.clipSerial;
        const changed = bridge.clipChangedUs;
        const mime = fileMime(bridge.getClipboardFormats());
        if (!mime)
            return false;
        let files;
        try {
            files = decodeFiles(mime, await bridge.readClipboard(mime));
        } catch {
            return false;
        }
        if (serial !== bridge.clipSerial || generation !== this._generation)
            return false;
        const key = files.paths.join('\n');
        const previous = this.items.find(item => item.key === key);
        if (previous)
            this.remove(previous.id);
        this.items.unshift({id: previous?.id ?? this._nextId--, key, files, serial, changed});
        this.items.length = Math.min(5, this.items.length);
        return true;
    }
}
