const API_URL = "https://api.github.com/repos/vinay-winai/DataBeam/releases/latest";
const LATEST_DOWNLOAD_BASE = "https://github.com/vinay-winai/DataBeam/releases/latest/download";
const FALLBACK_LATEST_RELEASE = {
    tag_name: null,
    html_url: "https://github.com/vinay-winai/DataBeam/releases/latest",
    assets: [
        { name: "DataBeam_android-arm64.apk", browser_download_url: `${LATEST_DOWNLOAD_BASE}/DataBeam_android-arm64.apk` },
        { name: "DataBeam_windows-x64-setup.exe", browser_download_url: `${LATEST_DOWNLOAD_BASE}/DataBeam_windows-x64-setup.exe` },
        { name: "databeam_windows-x64.exe", browser_download_url: `${LATEST_DOWNLOAD_BASE}/databeam_windows-x64.exe` },
        { name: "databeam_macos-universal.dmg", browser_download_url: `${LATEST_DOWNLOAD_BASE}/databeam_macos-universal.dmg` },
        { name: "databeam_macos-aarch64.dmg", browser_download_url: `${LATEST_DOWNLOAD_BASE}/databeam_macos-aarch64.dmg` },
        { name: "DataBeam-x86_64.AppImage", browser_download_url: `${LATEST_DOWNLOAD_BASE}/DataBeam-x86_64.AppImage` },
        { name: "DataBeam-aarch64.AppImage", browser_download_url: `${LATEST_DOWNLOAD_BASE}/DataBeam-aarch64.AppImage` },
        { name: "SHA256SUMS.txt", browser_download_url: `${LATEST_DOWNLOAD_BASE}/SHA256SUMS.txt` },
    ],
};

function safeGithubUrl(value) {
    if (typeof value !== "string" || !value) return null;
    try {
        const parsed = new URL(value);
        if (parsed.protocol === "https:" && parsed.hostname === "github.com") {
            return parsed.href;
        }
    } catch (_) { /* Reject malformed URLs from API responses. */ }
    return null;
}

function androidApkUrl() {
    const assets = Array.isArray(gReleaseData?.assets) ? gReleaseData.assets : [];
    const asset = assets.find(item => typeof item?.name === "string" && item.name.toLowerCase() === "databeam_android-arm64.apk");
    return safeGithubUrl(asset?.browser_download_url)
        || `${LATEST_DOWNLOAD_BASE}/DataBeam_android-arm64.apk`;
}

function syncPlatformChips() {
    if (typeof document.querySelectorAll !== "function") return;
    const chips = document.querySelectorAll("[data-os-chip]");
    chips.forEach(chip => {
        chip.hidden = gUserOS !== "unknown" && chip.dataset.osChip === gUserOS;
    });
}

function showAndroidDownload() {
    const button = document.getElementById("download-btn");
    button.href = androidApkUrl();
    button.querySelector(".btn-text").textContent = "Download Android APK";
    document.getElementById("download-status").textContent = "Android 8.0+ · ARM64";
    const badge = document.getElementById("version-badge");
    if (badge) badge.textContent = gReleaseData?.tag_name || "Latest Release";
    const secondary = document.getElementById("secondary-download");
    if (secondary) {
        secondary.style.display = "block";
        secondary.textContent = "Prefer Google Play? ";
        const playLink = document.createElement("a");
        playLink.href = "https://groups.google.com/g/databeam-closed-test";
        playLink.target = "_blank";
        playLink.rel = "noopener noreferrer";
        playLink.textContent = "Join the closed test";
        secondary.appendChild(playLink);
    }
    syncPlatformChips();
}

let gReleaseData = null;
let gUserOS = "unknown";
let gUserArch = null;

async function fetchLatestRelease() {
    try {
        const response = await fetch(API_URL);
        if (!response.ok) throw new Error(`Failed to fetch GitHub API (${response.status})`);
        const data = await response.json();
        gReleaseData = data;

        const badge = document.getElementById("version-badge");
        if (badge && data.tag_name) {
            badge.textContent = `${data.tag_name} Now Available`;
        }

        updateDownloadLinks();
    } catch (error) {
        console.warn("Using direct latest-release download links:", error);
        gReleaseData = FALLBACK_LATEST_RELEASE;
        const badge = document.getElementById("version-badge");
        if (badge) {
            badge.textContent = "Latest Release";
        }
        updateDownloadLinks();
    }
}

function detectOS() {
    const userAgent = window.navigator.userAgent.toLowerCase();
    if (userAgent.includes("android") || window.navigator.userAgentData?.platform === "Android") {
        return "android";
    } else if (userAgent.includes("win")) {
        return "windows";
    } else if (userAgent.includes("mac")) {
        return "mac";
    } else if (userAgent.includes("linux") || userAgent.includes("x11")) {
        return "linux";
    }
    return "unknown";
}

function detectUserAgentArch(userAgent) {
    if (/\b(aarch64|arm64)\b/i.test(userAgent)) return "arm64";
    // Chromium freezes Linux's UA/platform to x86_64 even on other CPUs.
    // Use its architecture hints instead; a denied hint needs a manual choice.
    if (/(Chrome|Chromium|Edg|OPR)\//i.test(userAgent)) return null;
    if (/\b(x86_64|amd64|x64)\b/i.test(userAgent)) return "x64";
    return null;
}

function detectHintArch(cpu) {
    if (cpu.bitness !== "64") return null;
    const architecture = (cpu.architecture || "").toLowerCase();
    if (["arm", "arm64", "aarch64"].includes(architecture)) return "arm64";
    if (["x86", "x86_64", "amd64", "x64"].includes(architecture)) return "x64";
    return null;
}

async function setupOSLinks() {
    gUserOS = detectOS();
    gUserArch = detectUserAgentArch(window.navigator.userAgent);

    const mainBtn = document.getElementById("download-btn");
    mainBtn.href = "https://github.com/vinay-winai/DataBeam/releases/latest";
    syncPlatformChips();
    if (gUserOS === "android") showAndroidDownload();

    if (["linux", "android"].includes(gUserOS) && window.navigator.userAgentData?.getHighEntropyValues) {
        try {
            const cpu = await window.navigator.userAgentData.getHighEntropyValues(["architecture", "bitness"]);
            gUserArch = detectHintArch(cpu);
        } catch (_) { /* Keep only a usable, explicit user-agent architecture. */ }
    }
    updateDownloadLinks();
}

function updateDownloadLinks() {
    syncPlatformChips();
    document.getElementById("link-android").href = androidApkUrl();
    if (gUserOS === "android") showAndroidDownload();
    if (!gReleaseData || !Array.isArray(gReleaseData.assets)) return;

    let windowsAsset = null;
    let windowsInstallerAsset = null;
    let macUnivAsset = null;
    let macAarchAsset = null;
    let checksumsAsset = null;
    const linuxAssets = { x64: null, arm64: null };

    gReleaseData.assets.forEach(asset => {
        if (typeof asset?.name !== "string") return;
        const name = asset.name.toLowerCase();
        const safeUrl = safeGithubUrl(asset.browser_download_url);
        if (!safeUrl) return;
        if (name.endsWith(".exe")) {
            if (name.includes("setup")) {
                if (!windowsInstallerAsset || name === "databeam_windows-x64-setup.exe") windowsInstallerAsset = safeUrl;
            } else if (!windowsAsset || name === "databeam_windows-x64.exe") {
                windowsAsset = safeUrl;
            }
        } else if (name.includes("macos-universal")) {
            if (!macUnivAsset || name === "databeam_macos-universal.dmg") macUnivAsset = safeUrl;
        } else if (name.includes("macos-aarch64")) {
            if (!macAarchAsset || name === "databeam_macos-aarch64.dmg") macAarchAsset = safeUrl;
        } else if (name.includes("mac") || name.includes("darwin")) {
            if (!macUnivAsset) macUnivAsset = safeUrl;
        } else if (name === "sha256sums.txt") {
            checksumsAsset = safeUrl;
        } else {
            const arch = name.includes("aarch64") || name.includes("arm64")
                ? "arm64"
                : name.includes("x86_64") || name.includes("x64")
                    ? "x64"
                    : null;
            if (arch && name.endsWith(".appimage")) {
                const preferred = arch === "arm64" ? "databeam-aarch64.appimage" : "databeam-x86_64.appimage";
                const legacy = `databeam_linux-${arch}.appimage`;
                if (!linuxAssets[arch] || name === preferred || (name === legacy && !linuxAssets[arch].toLowerCase().endsWith(`/${preferred}`))) {
                    linuxAssets[arch] = safeUrl;
                }
            }
        }
    });

    const releaseUrl = safeGithubUrl(gReleaseData.html_url) || FALLBACK_LATEST_RELEASE.html_url;

    document.getElementById("link-windows").href = windowsAsset || releaseUrl;
    const winSetupLink = document.getElementById("link-windows-setup");
    if (winSetupLink) winSetupLink.href = windowsInstallerAsset || releaseUrl;
    document.getElementById("link-mac").href = macUnivAsset || macAarchAsset || releaseUrl;
    const macArmLink = document.getElementById("link-mac-arm64");
    if (macArmLink) macArmLink.href = macAarchAsset || releaseUrl;
    document.getElementById("link-linux").href = linuxAssets.x64 || releaseUrl;
    document.getElementById("link-linux-arm64").href = linuxAssets.arm64 || releaseUrl;
    const checksumLink = document.getElementById("link-checksums");
    if (checksumLink) checksumLink.href = checksumsAsset || releaseUrl;

    if (gUserOS === "android") return;
    const linuxAppAsset = linuxAssets[gUserArch];

    const mainBtn = document.getElementById("download-btn");
    const statusText = document.getElementById("download-status");
    const btnText = mainBtn.querySelector(".btn-text");

    let autoUrl = null;
    const versionPrefix = gReleaseData.tag_name ? `Latest Release: ${gReleaseData.tag_name}` : "Latest Release";
    const secStatus = document.getElementById("secondary-download");
    if (secStatus) {
        secStatus.style.display = "none";
        secStatus.textContent = "";
    }

    if (gUserOS === "windows" && (windowsInstallerAsset || windowsAsset)) {
        autoUrl = windowsInstallerAsset || windowsAsset;
        statusText.textContent = windowsInstallerAsset
            ? `${versionPrefix} (Windows Installer)`
            : `${versionPrefix} (Windows)`;
        btnText.textContent = "Download for Windows";
        if (secStatus && windowsInstallerAsset && windowsAsset) {
            secStatus.style.display = "block";
            secStatus.textContent = "Prefer portable? ";
            const portableLink = document.createElement("a");
            portableLink.href = windowsAsset;
            portableLink.textContent = "Get standalone .exe";
            secStatus.appendChild(portableLink);
        }
    } else if (gUserOS === "mac" && (macUnivAsset || macAarchAsset)) {
        autoUrl = macUnivAsset || macAarchAsset;
        statusText.textContent = macUnivAsset
            ? `${versionPrefix} (macOS Universal)`
            : `${versionPrefix} (macOS Apple Silicon)`;
        btnText.textContent = "Download for macOS";
        if (secStatus && macUnivAsset && macAarchAsset) {
            secStatus.style.display = "block";
            secStatus.textContent = "On Apple Silicon? ";
            const aarchLink = document.createElement("a");
            aarchLink.href = macAarchAsset;
            aarchLink.textContent = "Get aarch64 build for smaller app size";
            secStatus.appendChild(aarchLink);
        }
    } else if (gUserOS === "linux") {
        if (linuxAppAsset) {
            autoUrl = linuxAppAsset;
            const archLabel = gUserArch === "arm64" ? "AArch64" : "x64";
            statusText.textContent = `${versionPrefix} (Linux ${archLabel})`;
            btnText.textContent = `Download Linux ${archLabel} AppImage`;
            const altArch = gUserArch === "arm64" ? "x64" : "arm64";
            const altUrl = linuxAssets[altArch];
            if (secStatus && altUrl) {
                secStatus.style.display = "block";
                secStatus.textContent = altArch === "arm64" ? "On ARM64? " : "On x86_64? ";
                const altLink = document.createElement("a");
                altLink.href = altUrl;
                altLink.textContent = altArch === "arm64"
                    ? "Get AArch64 AppImage"
                    : "Get x86_64 AppImage";
                secStatus.appendChild(altLink);
            }
        } else if (!gUserArch) {
            autoUrl = "#download-linux";
            statusText.textContent = "Choose your Linux architecture below.";
            btnText.textContent = "Choose Linux architecture";
        } else {
            autoUrl = releaseUrl;
            statusText.textContent = `${versionPrefix} (Linux)`;
            btnText.textContent = "View Linux downloads";
        }
    } else {
        autoUrl = releaseUrl;
        statusText.textContent = `${versionPrefix} (Cross-Platform)`;
        btnText.textContent = "View Latest Release";
    }

    mainBtn.href = autoUrl;
}

function highlightTargetCard(hash) {
    if (typeof document.querySelectorAll !== "function") return;
    if (!hash || !hash.startsWith("#download-")) return;
    const card = document.getElementById(hash.slice(1));
    if (!card || !card.classList?.contains("download-card")) return;
    document.querySelectorAll(".download-card.is-highlighted").forEach(el => {
        el.classList.remove("is-highlighted");
    });
    // Restart animation cleanly if the same OS chip is clicked twice.
    void card.offsetWidth;
    card.classList.add("is-highlighted");
}

function bindDownloadCardHighlights() {
    if (typeof document.querySelectorAll !== "function") return;
    document.querySelectorAll("[data-highlight-target]").forEach(link => {
        link.addEventListener("click", () => {
            const target = link.getAttribute("data-highlight-target");
            if (target) highlightTargetCard(target);
        });
    });
    if (window.location?.hash) {
        highlightTargetCard(window.location.hash);
    }
}

document.addEventListener("DOMContentLoaded", () => {
    bindDownloadCardHighlights();
    setupOSLinks();
    fetchLatestRelease();
});
