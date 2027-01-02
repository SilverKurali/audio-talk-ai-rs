// Asked once at voice start. Discard the title in Shell, including any
// directories. In ambiguous windows, let the user pin a workspace manually.
const codeEditors = new Map([
    ['code', 'visual studio code'], ['com.visualstudio.code', 'visual studio code'],
    ['code-insiders', 'visual studio code - insiders'],
    ['code-oss', 'code - oss'], ['vscodium', 'vscodium'], ['com.vscodium.codium', 'vscodium'],
    ['cursor', 'cursor'], ['antigravity', 'antigravity'], ['windsurf', 'windsurf'],
]);
const otherEditors = /^(?:dev\.zed\.zed|zed|jetbrains-(?:idea(?:-ce)?|goland|rustrover|pycharm(?:-ce)?|webstorm|clion|rider|phpstorm))$/;
const sourceFile = /\.(?:rs|go|[jt]sx?|py|java|kt|swift|vue|rb|cpp|cc|c|cs|h|zig|dart|php|svelte|ts|ex|scala)$/i;
const safeLabel = word => /^[\p{L}][\p{L}\p{N}_.-]{0,47}$/u.test(word) &&
    !word.includes('..') &&
    !/(?:^gh[pousr]_|github_pat_|^(?:sk|pk)[_-]|^token(?:[._-]|$)|password|secret|^AKIA|^private|^bearer|[0-9]{6}|[A-Za-z0-9]{28}|密码|口令|密钥|验证码)/i.test(word);

export function projectHint(app, title) {
    const none = ['', ''];
    if (!app || !title || title.length > 512 || /[\n\r\t]/.test(title))
        return none;
    const id = app.toLowerCase();
    const suffix = codeEditors.get(id);
    let project, file;
    if (suffix) {
        const end = title.length - suffix.length;
        if (end <= 3 || title.slice(end).toLowerCase() !== suffix ||
            !/^ [-–—] $/.test(title.slice(end - 3, end)))
            return none;
        const parts = title.slice(0, end - 3).split(/ [-–—] /);
        if (parts.length !== 2)
            return none;
        [file, project] = parts;
        project = project.replace(/ \(Workspace\)$/i, '');
    } else if (otherEditors.test(id)) {
        const parts = title.split(/ [–—-] /);
        if (parts.length !== 2 || !sourceFile.test(parts[1]))
            return none;
        [project, file] = parts;
    } else {
        return none;
    }
    if (!safeLabel(project))
        return none;

    const base = file.split('/').pop().replace(/^[●•* ]+/, '');
    const stem = base.replace(sourceFile, '');
    return [project, base !== stem && safeLabel(stem) ? stem : ''];
}
