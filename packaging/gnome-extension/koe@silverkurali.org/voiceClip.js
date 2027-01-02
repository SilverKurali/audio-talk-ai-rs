// Pure model shared by the Shell overlay and the regression tests.
const MAX_BYTES = 1024 * 1024;
const secret = /(?:-----BEGIN [\w ]*PRIVATE KEY-----|(?:^|[^\w])(?:sk-[\w-]{16,}|gh[pousr]_[\w-]{20,}|github_pat_\w+|AKIA[A-Z0-9]{16}|bearer\s+\S+)|(?:pass(?:word|wd)?|密码|口令密钥|api[_-]?key|secret|token|authorization|signature)["']?\s*[:=]\s*\S+)/i;

export function safeText(value) {
    return typeof value === 'string' && value.length <= MAX_BYTES &&
        value.trim() !== '' && !value.includes('\0') && !secret.test(value) &&
        new TextEncoder().encode(value).length <= MAX_BYTES;
}

export function choices(live, history) {
    return [...new Set([live, ...history].filter(safeText))];
}

const kinds = [
    {hint: /文件|路径|目录/, pattern: /^(?:\/|\.{1,2}\/|~\/)[^\n\r]+$/},
    {hint: /网址|链接|网站/, pattern: /^https?:\/\/\S+$/i},
    {hint: /代码|报错|日志/, pattern: /[{};\n]|\berror\b|traceback/i},
];

export function initialSelection(draft, items, liveAvailable) {
    const count = draft.commands.length;
    const selected = Array(count).fill(null);
    if (!liveAvailable || !items.length)
        return selected;
    if (count === 1)
        return [items[0]];

    // A shared cue ("比较两个文件") can govern several slots. When cues differ,
    // use the words immediately preceding each slot and never reuse an item.
    const hints = draft.parts.map(part => kinds.filter(k => k.hint.test(part)));
    const all = new Set(hints.flat());
    if (!all.size) {
        selected[count - 1] = items[0];
        return selected;
    }
    const remaining = items.map(text => ({text, kind: kinds.find(k => k.pattern.test(text))}));
    for (let i = count - 1; i >= 0; i--) {
        const kind = all.size === 1 ? [...all][0] : hints[i].length === 1 ? hints[i][0] : null;
        const index = remaining.findIndex(item => item.kind === kind);
        if (index >= 0)
            selected[i] = remaining.splice(index, 1)[0].text;
    }
    return selected;
}

export function canConfirm(values) {
    return values.length > 0 && values.every(safeText);
}

export function label(value, limit = 32) {
    const text = value.replace(/\r?\n/g, ' ↵ ').replace(/\t/g, '   ');
    if (text.length <= limit)
        return text;
    const front = Array.from(text.slice(0, 2 * limit));
    if (text.length <= 2 * limit && front.length <= limit)
        return text;
    const back = Array.from(text.slice(-2 * limit));
    const head = Math.floor(limit * 0.36);
    return front.slice(0, head).join('') + '…' + back.slice(head + 1 - limit).join('');
}

function gap(left, right) {
    return left && right && !/[\s（【「“‘(\[<\/]$/u.test(left) &&
        !/^[\s，、。！：；？.,:;!?）】」”’)\]>]/u.test(right) ? ' ' : '';
}

export function compose(draft, values) {
    if (draft.commands.length !== values.length || !canConfirm(values))
        throw new Error('剪贴板条目不可用');
    let result = draft.parts[0];
    for (const [i, text] of values.entries()) {
        const after = draft.parts[i + 1];
        if (text === draft.commands[i])
            result += text + after;
        else
            result += gap(result, text) + text + gap(text, after) + after;
    }
    return result;
}

// GTK's legacy plain conversion can escape non-ASCII bytes. Prefer explicit UTF-8.
export function textMime(formats) {
    return formats.find(m => /^text\/plain;\s*charset=utf-8$/i.test(m)) ??
        formats.find(m => /^text\/plain$/i.test(m));
}

// Auto-paste temporarily takes ownership. Only do that if we can restore the
// prior selection or return to an empty clipboard.
export function canRestore(formats) {
    if (formats.some(m => /passwordmanagerhint|sensitive|secret|copied-files|^text\/uri-list/i.test(m)))
        return false;
    return !formats.length || !!textMime(formats) || formats.some(m => m.startsWith('image/'));
}
