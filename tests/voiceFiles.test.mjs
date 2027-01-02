import test from 'node:test';
import assert from 'node:assert/strict';
import {FileShelf, fileMime, decodeFiles, fileOptions, restoreFile} from '../packaging/gnome-extension/koe@silverkurali.org/voiceFiles.js';
import {captureSources, outputDraft, slotMenu} from '../packaging/gnome-extension/koe@silverkurali.org/voiceSources.js';
import {compose} from '../packaging/gnome-extension/koe@silverkurali.org/voiceClip.js';

const gnome = 'x-special/gnome-copied-files';
const uri = 'text/uri-list';
const paths = ['/home/silver/下载/work/work2/交接 50%+ #.md', '/tmp/微蓝/WaylandHelper.rs'];
const uris = paths.map(p => 'file://' + p.split('/').map(encodeURIComponent).join('/'));
const data = s => new TextEncoder().encode(s);
const offer = data('copy\n' + uris.join('\n'));
const draft = {parts: ['资料是','。'], commands:['小鲸鱼叼过来']};
const bridge = (files = offer) => ({
    clipSerial: 9, clipChangedUs: 5,
    getClipboardFormats: () => ['text/plain;charset=utf-8', uri, gnome],
    async readClipboard(m) { assert.equal(m, gnome); return files; },
});

test('protected file offers cannot populate the shelf or act as a restore target', () => {
    for (const marker of ['application/X-KeePassXC', 'org.nspasteboard.ConcealedType',
        'application/x-secret', 'application/x-sensitive', 'application/x-kde-passwordManagerHint']) {
        assert.equal(fileMime([gnome, uri, 'text/plain', marker]), null);
    }
});

test('real file offers take priority over a plain text fallback and round trip byte for byte', () => {
    assert.equal(fileMime(bridge().getClipboardFormats()), gnome);
    assert.equal(fileMime([uri,'text/plain']), uri);
    const file = decodeFiles(gnome, offer);
    assert.deepEqual(file.paths, paths);
    assert.deepEqual(file.bytes, offer);
    assert.deepEqual(decodeFiles(uri, data('# comment\r\n' + uris.join('\r\n') + '\r\n')).paths, paths);
    assert.deepEqual(decodeFiles(gnome, data('copy\nfile://localhost/a%20+%23%252F')).paths, ['/a +#%2F']);
    assert.deepEqual(fileOptions(file).map(o => o.text), [
        paths.join('\n'), '交接 50%+ #.md\nWaylandHelper.rs', paths.map(p => '- ' + p).join('\n'), ...paths,
    ]);
});

test('reject moves, remote URLs, malformed paths, secrets, and incomplete groups without partial insertion', async () => {
    for (const formats of [[gnome,'x-kde-passwordManagerHint'], [uri,'application/x-kde-cutselection'],
        [uri,'application/x-secret'], ['text/plain'], ['text/uri-list-malformed']])
        assert.equal(fileMime(formats), null);
    for (const part of ['file://host/tmp/log','http://test/a','relative', 'file:////site/share',
        'file:///tmp/a%0Ab', 'file:///tmp/%00', 'file:///a%2fb', 'file:///tmp/../log',
        'file:///tmp/a?token=xx', 'file:///tmp/%FF', 'file:///tmp/%', 'file:///tmp/%E2%80%AE',
        'file:///tmp/a#b', 'file:///x/%2e', 'file:///tmp/.env', 'file:///home/u/.ssh/id_rsa'])
        assert.throws(() => decodeFiles(gnome, data('copy\n' + uris[0] + '\n' + part)), part);
    for (const invalid of ['cut\n' + uris[0], 'copy\n', 'copy\n' + Array(65).fill(uris[0]).join('\n')]) {
        const model = await captureSources(draft, bridge(data(invalid)), ['old'], 10);
        assert.deepEqual(model.values, [null]);
        assert.equal(restoreFile(model, bridge()), null);
        assert.ok(model.reasons[0]);
    }
});

test('single and multiple files offer paths, names and lists without rewriting the files', async () => {
    const b = bridge();
    const single = await captureSources(draft, bridge(data('copy\n'+uris[0])), [], 10);
    assert.equal(compose(draft, single.values), '资料是 ' + paths[0] + '。');
    assert.deepEqual(slotMenu(draft, single, 0), [paths[0], '交接 50%+ #.md', draft.commands[0]]);
    const model = await captureSources(draft, b, ['old'], 10);
    assert.equal(model.values[0], paths.join('\n'));
    assert.deepEqual(slotMenu(draft, model, 0).slice(0,5), fileOptions(model.files).map(o=>o.text));
    assert.equal(slotMenu(draft, model, 0).at(-2), 'old');
    const names = await captureSources({...draft,parts:['文件名是','。']},b,[],10);
    assert.equal(names.values[0], '交接 50%+ #.md\nWaylandHelper.rs');
    const list = await captureSources({...draft,parts:['文件清单','']},b,[],10);
    assert.equal(list.values[0], paths.map(path => '- ' + path).join('\n'));
    const pair = {parts:['比较文件','和','。'],commands:['猫猫叼过来','插入刚才那条']};
    assert.deepEqual((await captureSources(pair,b,['/old'],10)).values, paths);
    assert.deepEqual(restoreFile(model, b).bytes, offer);
    b.clipSerial++;
    assert.equal(restoreFile(model,b),null);
});

test('never read protected file offers or use a different owner after an asynchronous read', async () => {
    const b = bridge();
    b.getClipboardFormats = () => ['x-kde-passwordManagerHint',gnome];
    b.readClipboard = () => assert.fail('protected data');
    assert.deepEqual((await captureSources(draft,b,[],10)).values, [null]);
    const racing = bridge();
    racing.readClipboard = () => {racing.clipSerial++;return offer;};
    const stale = await captureSources(draft,racing,[],10);
    assert.deepEqual(stale.values,[null]);
    assert.equal(restoreFile(stale,racing),null);
    assert.deepEqual(slotMenu(draft,stale,0),draft.commands);
});


test('a standalone file and a final list stay free of ASR punctuation in the preview and output', async () => {
    const standalone = {parts: ['', '。'], commands: draft.commands};
    const single = await captureSources(standalone, bridge(data('copy\n' + uris[0])), [], 10);
    const projected = outputDraft(standalone, single);
    assert.equal(compose(projected, single.values), paths[0]);
    assert.deepEqual(standalone.parts, ['', '。']);
    single.values[0] = standalone.commands[0];
    assert.equal(compose(outputDraft(standalone, single), single.values), '小鲸鱼叼过来。');
    assert.equal(outputDraft(standalone, null), standalone);
    const list = await captureSources(draft, bridge(), [], 10);
    list.values[0] = list.options[2].text;
    assert.equal(compose(outputDraft(draft, list), list.values), '资料是\n- ' + paths.join('\n- '));
    list.values[0] = '历史里的文字';
    assert.equal(outputDraft(draft, list), draft);
    const middle = {...draft, parts: ['放在', '，明天看。']};
    list.values[0] = paths[0];
    assert.equal(compose(outputDraft(middle, list), list.values), '放在 ' + paths[0] + '，明天看。');
});

test('only five local copy groups survive in memory, with stable deletion, deduplication and no pin', async () => {
    const shelf = new FileShelf();
    const b = bridge();
    assert.equal(await shelf.capture(b), true);
    const first = shelf.items[0].id;
    assert.ok(first < 0);
    assert.equal(shelf.current(b.clipSerial), true);
    assert.equal(shelf.current(b.clipSerial + 1), false);
    assert.deepEqual(shelf.get(first).paths, paths);
    assert.equal(await shelf.capture(b), true);
    assert.equal(shelf.items.length, 1);
    for (let i = 1; i <= 6; i++)
        await shelf.capture(bridge(data('copy\nfile:///tmp/' + i)));
    assert.equal(shelf.items.length, 5);
    assert.equal(shelf.get(first), undefined);
    assert.deepEqual(shelf.items.map(i => i.files.names[0]), ['6','5','4','3','2']);
    assert.equal(shelf.get(1), undefined);
    shelf.remove(shelf.items[1].id);
    assert.equal(shelf.items.length, 4);
    shelf.clear();
    assert.deepEqual(shelf.items, []);
    assert.equal(shelf.current(b.clipSerial), false);
    await shelf.capture(b);
    assert.equal(shelf.get(first), undefined);
});

test('file shelf drops protected, stale, switched and explicitly cleared offers', async () => {
    const shelf = new FileShelf();
    const blocked = bridge();
    blocked.getClipboardFormats = () => [gnome, 'application/x-secret'];
    blocked.readClipboard = () => assert.fail('never request protected files');
    assert.equal(await shelf.capture(blocked), false);
    assert.equal(await shelf.capture(bridge(data('cut\n' + uris[0]))), false);
    const racing = bridge();
    racing.readClipboard = async () => { racing.clipSerial++; return offer; };
    assert.equal(await shelf.capture(racing), false);
    const pending = shelf.capture(bridge());
    shelf.clear();
    assert.equal(await pending, false);
    assert.equal(shelf.items.length, 0);
});

test('a reported cut or protected offer never falls through to the plain text flavor', async () => {
    const b = bridge();
    b.getClipboardFormats = () => ['application/x-kde-cutselection', 'text/plain'];
    b.readClipboard = () => assert.fail('do not read');
    const v = await captureSources(draft,b,[],10);
    assert.equal(v.values[0], null);
    assert.equal(v.reasons[0], '已跳过无法确认的文件操作');
});

test('file names read naturally inside a sentence and stay on their own lines when copied alone', async () => {
    const middle = {parts: ['交接文档放在', '，明天用。'], commands: draft.commands};
    const m = await captureSources(middle,bridge(),[],10);
    m.values[0] = m.options[1].text;
    assert.equal(compose(outputDraft(middle,m),m.values), '交接文档放在 交接 50%+ #.md、WaylandHelper.rs，明天用。');
    const single = await captureSources({...draft, parts: ['', '。']},bridge(),[],10);
    assert.equal(single.options[1].text, '交接 50%+ #.md\nWaylandHelper.rs');
});

test('two explicit slots can use two separate file copies without reading future or disabled history', async () => {
    const shelf = new FileShelf();
    const b = bridge(data('copy\n' + uris[0]));
    await shelf.capture(b);
    const second = bridge(data('copy\n' + uris[1]));
    second.clipChangedUs = 8;
    await shelf.capture(second);
    assert.deepEqual(shelf.pathsBefore(4), []);
    assert.deepEqual(shelf.pathsBefore(6), [paths[0]]);
    const pair = {parts: ['比较文件', '和', '。'], commands: ['取第一条','取第二条']};
    assert.deepEqual((await captureSources(pair, second, [], 10)).values, [null, paths[1]]);
    const model = await captureSources(pair, second, [], 10, shelf.pathsBefore(10));
    assert.deepEqual(model.values, paths);
    const noRead = await captureSources(pair, second, [], 6, shelf.pathsBefore(6));
    assert.deepEqual(noRead.values, [null, null]);
    assert.deepEqual(slotMenu(pair, noRead, 0), [paths[0], '取第一条']);
});

test('file failure messages are actionable but do not expose exceptions or copied locations', async () => {
    const reason = async (b) => (await captureSources(draft, b, [], 10)).reasons[0];
    assert.equal(await reason(bridge(data('copy\nfile:///a/.env'))), '已跳过敏感或异常路径');
    assert.equal(await reason(bridge(data('copy\nfile://remote/docs'))), '仅支持本地文件');
    const bad = bridge();
    bad.readClipboard = async () => { throw new Error('file:///home/private'); };
    assert.equal(await reason(bad), '无法安全读取文件，请改选文本');
});
