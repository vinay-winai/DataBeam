const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');
const test = require('node:test');
const source = fs.readFileSync(require('node:path').join(__dirname, '../docs/script.js'), 'utf8');
function page(os, release) {
    const elements = new Map();
    const element = id => {
        if (!elements.has(id)) elements.set(id, {style: {}, href: '', _text: '', get textContent() { return this._text; }, set textContent(v) { this._text = v; this.children.length = 0; }, innerHTML: '', children: [], appendChild(child) { this.children.push(child); }, querySelector: () => element('button-label')});
        return elements.get(id);
    };
    const context = vm.createContext({URL, console, document: {getElementById: element, createElement: () => ({style: {}, href: '', textContent: ''}), addEventListener() {}}, window: {navigator: {userAgent: os}}, fetch: async () => {throw Error('offline');}});
    vm.runInContext(source, context);
    vm.runInContext(`gUserOS=${JSON.stringify(os)};gReleaseData=${JSON.stringify(release)};updateDownloadLinks();`, context);
    return {element, context};
}
const release = {tag_name: 'v0.9.5', html_url: 'https://github.com/vinay-winai/DataBeam/releases/tag/v0.9.5', assets: [
    {name: 'DataBeam_android-arm64.apk', browser_download_url: 'https://github.com/vinay-winai/DataBeam/releases/download/v0.9.5/DataBeam_android-arm64.apk'},
    {name: 'DataBeam_windows-x64.exe', browser_download_url: 'https://github.com/vinay-winai/DataBeam/releases/download/v0.9.5/DataBeam_windows-x64.exe'},
    {name: 'DataBeam_linux-arm64.AppImage', browser_download_url: 'https://github.com/vinay-winai/DataBeam/releases/download/v0.9.5/DataBeam_linux-arm64.AppImage'},
]};
test('Android downloads its native APK instead of a Linux AppImage', () => {
    const p = page('android', release);
    assert.equal(p.element('download-btn').href, 'https://github.com/vinay-winai/DataBeam/releases/download/v0.9.5/DataBeam_android-arm64.apk');
    assert.equal(p.element('button-label').textContent, 'Download Android APK');
    assert.equal(p.element('link-linux-arm64').href, 'https://github.com/vinay-winai/DataBeam/releases/download/v0.9.5/DataBeam_linux-arm64.AppImage');
});
test('Android and desktop downloads fall back to latest direct URLs when API fails', async () => {
    const androidPage = page('android', null);
    await vm.runInContext('fetchLatestRelease()', androidPage.context);
    assert.match(androidPage.element('download-btn').href, /releases\/latest\/download\/DataBeam_android-arm64\.apk$/);
    assert.match(androidPage.element('download-status').textContent, /Android 8\.0\+/);
    assert.equal(androidPage.element('secondary-download').children.length, 1);
    assert.equal(androidPage.element('secondary-download').children[0].href, 'https://groups.google.com/g/databeam-closed-test');

    const windowsPage = page('windows', null);
    await vm.runInContext('fetchLatestRelease()', windowsPage.context);
    assert.match(windowsPage.element('download-btn').href, /releases\/latest\/download\/DataBeam_windows-x64-setup\.exe$/);
    assert.equal(windowsPage.element('button-label').textContent, 'Download for Windows');
    assert.equal(windowsPage.element('download-status').textContent, 'Latest Release (Windows Installer)');
    assert.equal(windowsPage.element('secondary-download').children.length, 1);
    assert.match(windowsPage.element('secondary-download').children[0].href, /releases\/latest\/download\/databeam_windows-x64\.exe$/);
    assert.match(windowsPage.element('link-linux').href, /releases\/latest\/download\/DataBeam-x86_64\.AppImage$/);
    assert.match(windowsPage.element('link-linux-arm64').href, /releases\/latest\/download\/DataBeam-aarch64\.AppImage$/);
});
test('Windows prefers the installer app and exposes the portable exe as the alternate option', () => {
    const legacy = page('windows', release);
    assert.equal(legacy.element('download-btn').href, 'https://github.com/vinay-winai/DataBeam/releases/download/v0.9.5/DataBeam_windows-x64.exe');
    assert.equal(legacy.element('button-label').textContent, 'Download for Windows');
    const withSetup = {tag_name: 'v1.5.0', html_url: 'https://github.com/vinay-winai/DataBeam/releases/tag/v1.5.0', assets: [
        {name: 'DataBeam_windows-x64-setup.exe', browser_download_url: 'https://github.com/vinay-winai/DataBeam/releases/download/v1.5.0/DataBeam_windows-x64-setup.exe'},
        {name: 'databeam_windows-x64.exe', browser_download_url: 'https://github.com/vinay-winai/DataBeam/releases/download/v1.5.0/databeam_windows-x64.exe'},
    ]};
    const p = page('windows', withSetup);
    assert.equal(p.element('download-btn').href, 'https://github.com/vinay-winai/DataBeam/releases/download/v1.5.0/DataBeam_windows-x64-setup.exe');
    assert.equal(p.element('download-status').textContent, 'Latest Release: v1.5.0 (Windows Installer)');
    assert.equal(p.element('secondary-download').children.length, 1);
    assert.equal(p.element('secondary-download').children[0].href, 'https://github.com/vinay-winai/DataBeam/releases/download/v1.5.0/databeam_windows-x64.exe');
});
test('Linux links match AppImage filenames without linux prefix and offer the other arch', () => {
    const clean = {tag_name: 'v0.9.8', html_url: 'https://github.com/vinay-winai/DataBeam/releases/tag/v0.9.8', assets: [
        {name: 'DataBeam-x86_64.AppImage', browser_download_url: 'https://github.com/vinay-winai/DataBeam/releases/download/v0.9.8/DataBeam-x86_64.AppImage'},
        {name: 'DataBeam-aarch64.AppImage', browser_download_url: 'https://github.com/vinay-winai/DataBeam/releases/download/v0.9.8/DataBeam-aarch64.AppImage'},
    ]};
    const p = page('linux', clean);
    vm.runInContext('gUserArch="x64";updateDownloadLinks();', p.context);
    assert.equal(p.element('link-linux').href, 'https://github.com/vinay-winai/DataBeam/releases/download/v0.9.8/DataBeam-x86_64.AppImage');
    assert.equal(p.element('link-linux-arm64').href, 'https://github.com/vinay-winai/DataBeam/releases/download/v0.9.8/DataBeam-aarch64.AppImage');
    assert.equal(p.element('download-btn').href, 'https://github.com/vinay-winai/DataBeam/releases/download/v0.9.8/DataBeam-x86_64.AppImage');
    assert.equal(p.element('secondary-download').children.length, 1);
    assert.equal(p.element('secondary-download').children[0].href, 'https://github.com/vinay-winai/DataBeam/releases/download/v0.9.8/DataBeam-aarch64.AppImage');
});
test('Untrusted API URLs are rejected and macOS secondary link avoids innerHTML', () => {
    const hostile = {tag_name: 'v1.2.0', html_url: 'javascript:alert(1)', assets: [
        {name: 'DataBeam_windows-x64.exe', browser_download_url: 'https://evil.example/payload.exe'},
        {name: 'databeam_macos-universal.dmg', browser_download_url: 'https://github.com/vinay-winai/DataBeam/releases/download/v1.2.0/databeam_macos-universal.dmg'},
        {name: 'databeam_macos-aarch64.dmg', browser_download_url: 'https://github.com/vinay-winai/DataBeam/releases/download/v1.2.0/databeam_macos-aarch64.dmg'},
    ]};
    const win = page('windows', hostile);
    assert.equal(win.element('link-windows').href, 'https://github.com/vinay-winai/DataBeam/releases/latest');
    const mac = page('mac', hostile);
    assert.equal(mac.element('secondary-download').innerHTML, '');
    assert.equal(mac.element('secondary-download').children.length, 1);
    assert.equal(mac.element('secondary-download').children[0].href, 'https://github.com/vinay-winai/DataBeam/releases/download/v1.2.0/databeam_macos-aarch64.dmg');

    const aarchOnly = {tag_name: 'v1.2.0', assets: [
        {name: 'databeam_macos-aarch64.dmg', browser_download_url: 'https://github.com/vinay-winai/DataBeam/releases/download/v1.2.0/databeam_macos-aarch64.dmg'},
    ]};
    const macSingle = page('mac', aarchOnly);
    assert.equal(macSingle.element('secondary-download').children.length, 0);
});
