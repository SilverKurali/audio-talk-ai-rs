// Source data stays in the local preview. Only the user's spoken fragments and
// the type of each placeholder cross the application / Shell boundary.
import {alternatives, canRestore, choices, initialSelection, safeText, textMime} from './voiceClip.js';
import {decodeFiles, FileOfferError, fileMime, fileOptions} from './voiceFiles.js';

export function sourceSlots(draft) {
    if (draft.sources === undefined)
        return draft.commands.map(() => 'clipboard');
    if (!Array.isArray(draft.sources) || draft.sources.length !== draft.commands.length ||
        !draft.sources.every(type => type === 'clipboard' || type === 'selection'))
        throw new Error('Invalid dictation sources');
    return draft.sources;
}

async function readOffer(bridge, source, stopped) {
    const primary = source === 'selection';
    const empty = primary ? '未获取选区，请选中文字后重试' : '剪贴板没有文本';
    const changed = primary ? '停录后选区已更改，请重新选择' : '停录后剪贴板已更改，请选一条';
    const timestamp = primary ? bridge.primaryChangedUs : bridge.clipChangedUs;
    if (timestamp > stopped)
        return {reason: changed};
    const formats = bridge.getClipboardFormats(source);
    if (formats.some(m => /passwordmanagerhint|sensitive|secret/i.test(m)))
        return {reason: '已跳过受保护内容'};
    if (formats.some(m => /copied-files|cutselection|^text\/uri-list/i.test(m))) {
        const mime = fileMime(formats);
        if (primary || !mime)
            return {reason: primary ? empty : '已跳过无法确认的文件操作'};
        try {
            const files = decodeFiles(mime, await bridge.readClipboard(mime, source));
            return {files, value: files.paths.join('\n')};
        } catch (err) {
            const reason = err instanceof FileOfferError
                ? err.message : '无法安全读取文件，请改选文本';
            return {reason};
        }
    }
    if (formats.some(m => m.startsWith('image/')))
        return {reason: primary ? empty : '剪贴板是图片，请选文本'};
    const mime = textMime(formats);
    if (!mime)
        return {reason: empty};
    try {
        const bytes = await bridge.readClipboard(mime, source);
        if (bytes.length > 1024 * 1024)
            return {reason: '文本超过 1 MiB，请缩小范围'};
        const value = new TextDecoder('utf-8', {fatal: true, ignoreBOM: true}).decode(bytes);
        if (!value.trim())
            return {reason: empty};
        if (!safeText(value))
            return {reason: '已隐藏可能敏感的文本'};
        return {value};
    } catch {
        return {reason: '读取失败，请重新选择'};
    }
}

export async function captureSources(draft, bridge, history, stopped, previousFiles = []) {
    const sources = sourceSlots(draft);
    const needsClip = sources.includes('clipboard');
    const {clipSerial, primarySerial} = bridge;
    const [clip, primary] = await Promise.all([
        needsClip ? readOffer(bridge, 'clipboard', stopped) : {},
        sources.includes('selection') ? readOffer(bridge, 'selection', stopped) : {},
    ]);
    // Either owner can change while the other transfer is still pending.
    if (clipSerial !== bridge.clipSerial) {
        clip.value = null;
        clip.files = null;
        clip.reason = '停录后剪贴板已更改，请选一条';
    }
    if (primarySerial !== bridge.primarySerial) {
        primary.value = null;
        primary.reason = '停录后选区已更改，请重新选择';
    }
    const files = clip.files ?? null;
    const inline = sources.length === 1 && !/^[\s。！？.!?]*$/.test(draft.parts[1]);
    const options = files ? fileOptions(files, inline ? '、' : '\n') : [];
    // The last path in the offer is the newest to the existing reverse picker.
    // Aggregate forms are presentation choices, not additional copied items.
    const items = needsClip ? files
        ? choices(null, [...files.paths.slice().reverse(), ...previousFiles, ...history])
        : choices(clip.value, [...history, ...previousFiles]) : [];
    const selection = primary.value ?? null;
    const values = initialSelection(draft, items, !!clip.value, selection);
    if (files && sources.filter(s => s === 'clipboard').length === 1) {
        const i = sources.indexOf('clipboard');
        const hint = draft.parts[i];
        const index = /文件名(?:称)?(?:是|为)?\s*$/.test(hint) ? 1 :
            /清单(?:是|为)?\s*$/.test(hint) && options.length > 2 ? 2 : 0;
        values[i] = options[index].text;
    }
    const reasons = sources.map(source => source === 'selection' ? primary.reason : clip.reason);
    return {values, items, selection, reasons, files, options, clipSerial};
}

// Apply the same presentation rule to the preview and the eventual paste.
// Only discard ASR punctuation, never characters from the selected source.
// Keep the original draft available if the user restores the spoken command.
export function outputDraft(draft, model) {
    if (!model || draft.commands.length !== 1)
        return draft;
    const [before, after] = draft.parts;
    const [value] = model.values;
    if (!value || value === draft.commands[0] || !/^[\s。！？.!?]*$/.test(after))
        return draft;
    if (!before.trim())
        return {...draft, parts: ['', '']};
    if (model.files && value.includes('\n') && model.options.some(o => o.text === value))
        return {...draft, parts: [before.trimEnd() + '\n', '']};
    return draft;
}

export function slotMenu(draft, model, index) {
    const candidates = sourceSlots(draft)[index] === 'selection'
        ? (model.selection ? [model.selection] : [])
        : [...new Set([...model.options.map(o => o.text), ...alternatives(draft, model.items, index)])];
    return [...candidates, draft.commands[index]];
}

// A paste into the source editor would replace exactly the text we just read.
// Never submit a potentially multiline excerpt to a terminal on window change.
export function canPasteSelection(original, target, terminal, formats, fileRestore = false) {
    return !!original && !!target && original !== target && !terminal && (fileRestore || canRestore(formats));
}
