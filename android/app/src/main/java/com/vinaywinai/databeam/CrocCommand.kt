package com.vinaywinai.databeam

import java.io.File

/**
 * Shared leaf-level croc argv/env contract for real transfers and the
 * isolated relay-password probe. Callers still own their shell wrapper,
 * process, stdin/cwd, transfer-only flags/env, and lifecycle; the probe
 * adds only `--no-local`/`--out` itself and never receives transfer-only env
 * such as the SAS gate, reconnect window, VPN waits, or receipts.
 */
internal object CrocCommand {

    internal fun baseArgs(
        binaryPath: String,
        relay: String,
        relayPassword: String,
        localOnly: Boolean = false,
    ): MutableList<String> {
        val args = mutableListOf(binaryPath, "--yes", "--ignore-stdin")
        if (localOnly) {
            args.add("--local")
        } else {
            args.addAll(listOf("--relay", relay))
            if (relayPassword.isNotEmpty()) args.add("--disable-clipboard")
        }
        return args
    }

    internal fun applyBaseEnvironment(
        environment: MutableMap<String, String>,
        secret: String,
        relayPassword: String,
        homeDir: File,
        tmpDir: File,
    ) {
        environment["CROC_SECRET"] = secret
        environment["HOME"] = homeDir.absolutePath
        environment["TMPDIR"] = tmpDir.absolutePath
        // Progress mode newline-terminates status lines; without it croc
        // writes `looking for sender...` with `\r` and no newline.
        environment["DATABEAM_CROC_PROGRESS"] = "1"
        environment["CROC_NO_UPDATE_CHECK"] = "1"
        if (relayPassword.isNotEmpty()) {
            environment["CROC_PASS"] = relayPassword
        } else {
            environment.remove("CROC_PASS")
        }
    }
}
