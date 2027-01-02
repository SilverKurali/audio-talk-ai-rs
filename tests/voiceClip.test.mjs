import test from 'node:test';
import assert from 'node:assert/strict';
import {previewKind, compose, choices, initialSelection, label, safeText, canConfirm} from '../packaging/gnome-extension/koe@silverkurali.org/voiceClip.js';

const path = '/home/silver/下载/work/work2/HANDOFF.md';
const draft = {parts: ['交接文档放在', '，里面有下一步计划。'], commands: ['猫猫，叼过来']};
test('long path is kept byte-for-byte, even if the chip is abbreviated', () => {
    assert.equal(compose(draft, [path]), '交接文档放在 /home/silver/下载/work/work2/HANDOFF.md，里面有下一步计划。');
    const long = path.repeat(15);
    assert.ok(label(long).includes('…'));
    assert.ok(label(long).endsWith('HANDOFF.md'));
    assert.equal(compose({parts: ['', ''], commands: ['插入刚才那条']}, [long]), long);
});
test('indentation, trailing space, punctuation, embedded commands and URLs survive', () => {
    const code = '  fn 你好() {\r\n\t// 猫猫，叼过来\r\n}  ';
    assert.equal(compose(draft, [code]), '交接文档放在  fn 你好() {\r\n\t// 猫猫，叼过来\r\n}  ，里面有下一步计划。');
    assert.equal(compose(draft, ['https://e.test/a?b=2&c=3#id']), '交接文档放在 https://e.test/a?b=2&c=3#id，里面有下一步计划。');
    assert.equal(compose(draft, [draft.commands[0]]), '交接文档放在猫猫，叼过来，里面有下一步计划。');
});
test('multiple files ignore logs, keep copy order and can be replaced separately', () => {
    const pair = {parts: ['比较两个文件', '和', '。'], commands: ['猫猫叼过来', '插入刚才那条']};
    const items = choices('/tmp/b', ['/tmp/b', 'error 42', '/tmp/a']);
    assert.deepEqual(initialSelection(pair, items, true), ['/tmp/a', '/tmp/b']);
    assert.equal(compose(pair, ['/tmp/a','/tmp/c']), '比较两个文件 /tmp/a 和 /tmp/c。');
    assert.deepEqual(initialSelection(pair, ['/tmp/b'], true), [null, '/tmp/b']);
});
test('different hints resolve by slot, ambiguous history stays unselected', () => {
    const commands = ['插入刚才那条', '猫猫叼过来'];
    const items = ['https://foo.bar', '/tmp/A', '/tmp/old'];
    const pick = parts => initialSelection({parts, commands}, items, true);
    assert.deepEqual(pick(['文件', '网址', '。']), ['/tmp/A', 'https://foo.bar']);
    assert.deepEqual(pick(['网址', '文件', '。']), ['https://foo.bar', '/tmp/A']);
    assert.deepEqual(pick(['比较', '和', '。']), [null, 'https://foo.bar']);
    assert.deepEqual(pick(['代码', '文件', '。']), [null, '/tmp/A']);
});
test('empty clipboard, changed owner, images and secrets never silently fall back', () => {
    assert.deepEqual(initialSelection(draft, [path], false), [null]);
    for (const bad of ['', '   ', 'key\0bad', 'AB'.repeat(524289), 'sk-'+'x'.repeat(35), 'password=example', 'https://host/?token=12345678']) {
        assert.equal(safeText(bad), false);
        assert.equal(canConfirm([bad]), false);
    }
    assert.equal(canConfirm([path, null]), false);
    assert.equal(canConfirm([path]), true);
    assert.deepEqual(choices(null, ['password=example', path]), [path]);
});

test('GTK offers escaped bytes before UTF-8, preserve the Chinese path on read and restore', async () => {
    const {textMime} = await import('../packaging/gnome-extension/koe@silverkurali.org/voiceClip.js');
    assert.equal(textMime(['text/plain', 'text/plain;charset=utf-8']), 'text/plain;charset=utf-8');
    assert.equal(textMime(['text/plain; charset=UTF-8']), 'text/plain; charset=UTF-8');
    assert.equal(textMime(['text/plain']), 'text/plain');
});

test('paste needs a restorable clipboard, including no original owner', async () => {
    const {canRestore} = await import('../packaging/gnome-extension/koe@silverkurali.org/voiceClip.js');
    for (const formats of [[], ['text/plain'], ['image/png']])
        assert.equal(canRestore(formats), true);
    for (const formats of [['text/plain', 'x-kde-passwordManagerHint'], ['text/uri-list', 'text/plain'],
        ['application/octet-stream'], ['x-special/gnome-copied-files']])
        assert.equal(canRestore(formats), false);
});

const src = '  fn read() {\n    log::error!("oops");\n}  ';
const log = 'error[E0308]: mismatched types\n --> src/main.rs:2:3';
const url = 'https://example.org/errors?q=error#log';
const mixed = parts => ({parts, commands: parts.slice(1).map(() => '猫猫叼过来')});

test('source, compiler errors, tracebacks, URLs and paths each go to their own slot', () => {
    const file = '/home/silver/Error Log/示例.rs';
    const draft = mixed(['把代码', '放到文件', '，报错是', '，参考链接', '。']);
    for (const error of [log, 'TypeError: undefined is not a function', 'Traceback (most recent call last):\n  File "a.py"\nKeyError: 2']) {
        const items = [src, url, error, file];
        assert.deepEqual(initialSelection(draft, items, true), [src, file, error, url]);
        assert.deepEqual(initialSelection(draft, [...items].reverse(), true), [src, file, error, url]);
    }
});

test('neutral multiline text and copied prose never fill missing code or error slots', () => {
    const draft = mixed(['先看代码', '，错误信息是', '。']);
    const items = ['要点一\n要点二', 'We can fix this error later.', '普通文字；', url];
    assert.deepEqual(initialSelection(draft, items, true), [null, null]);
    assert.deepEqual(initialSelection(draft, [src, ...items], true), [src, null]);
    assert.deepEqual(initialSelection(draft, [log, ...items], true), [null, log]);
    assert.deepEqual(initialSelection(draft, [src, log], false), [null, null]);
});

test('single slot keeps the actual clipboard, multi-slot offers matching alternatives first', async () => {
    const {alternatives} = await import('../packaging/gnome-extension/koe@silverkurali.org/voiceClip.js');
    const parts = ['代码是', '，日志是', '。'];
    const items = [url, src, log, 'const id = 1;', 'unrelated'];
    assert.deepEqual(initialSelection(mixed(['代码', '。']), items, true), [url]);
    assert.deepEqual(alternatives(mixed(parts), items, 0), [src, 'const id = 1;', url, log, 'unrelated']);
    assert.deepEqual(alternatives(mixed(parts), items, 1), [log, url, src, 'const id = 1;', 'unrelated']);
    assert.deepEqual(alternatives(mixed(['比较', '和', '。']), items, 1), items);
    assert.equal(items[0], url);
});

test('closing punctuation stays attached to the preceding chip only in the preview', async () => {
    const {previewParts} = await import('../packaging/gnome-extension/koe@silverkurali.org/voiceClip.js');
    const pair = mixed(['查看（', '），报错是', '。']);
    const values = ['/tmp/a', log];
    const before = compose(pair, values);
    assert.deepEqual(previewParts(pair), [
        {spoken: '查看（', suffix: '），'}, {spoken: '报错是', suffix: '。'}, {spoken: '', suffix: ''},
    ]);
    assert.equal(compose(pair, values), before);
    assert.deepEqual(previewParts(draft), [
        {spoken: '交接文档放在', suffix: '，'}, {spoken: '里面有下一步计划。', suffix: ''},
    ]);
});

test('temporary notes can cycle, join in order, and delete without overwriting originals', async () => {
    const {NoteDeck} = await import('../packaging/gnome-extension/koe@silverkurali.org/voiceClip.js');
    const notes = new NoteDeck();
    assert.equal(notes.add('token=123456'), false);
    assert.equal(notes.add('   '), false);
    assert.equal(notes.add('x'.repeat(4097)), false);
    assert.equal(notes.add('补测试'), true);
    assert.equal(notes.add('  const x = 42;  '), true);
    assert.equal(notes.current, '  const x = 42;  ');
    assert.equal(notes.join(), true);
    assert.equal(notes.current, '补测试\n  const x = 42;  ');
    notes.remove();
    assert.equal(notes.current, '  const x = 42;  ');
    notes.cycle();
    assert.equal(notes.current, '补测试');
    notes.cycle();
    assert.equal(notes.current, '  const x = 42;  ');
    for (const v of ['a','b','c']) assert.equal(notes.add(v), true);
    assert.equal(notes.add('d'), false);
    assert.equal(notes.join(), false);
    assert.equal(notes.current, 'c');
    notes.clear();
    assert.equal(notes.current, undefined);
    assert.equal(notes.join(), false);
});

test('clipboard visuals use the same bounded classification as voice suggestions', () => {
    for (const [text, kind] of [
        ['https://example.com/path?q=Koe', 'url'], ['/tmp/Koe 项目/main.rs', 'path'],
        ['fn run() {}', 'code'], ['error[E0425]: missing name', 'log'],
        ['这是一句话。', 'text'], [undefined, 'text'],
    ]) assert.equal(previewKind(text), kind);
});
