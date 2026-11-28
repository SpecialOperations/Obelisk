import Foundation
import os

/// Bridges macOS Unity VRChat SDK World "Build & Test" launches into Obelisk FX.
///
/// Unity's VRChat Worlds SDK (`VRCWorldAssetExporter.RunWorldTestDesktop`) launches
/// the configured client path (`EditorPrefs` key `VRC_installedClientPath`) with:
///   `--url=create?roomId=<id>&hidden=true&name=BuildAndRun&url=file:///<escaped.vrcw>`
///   `[--no-vr] [--watch-worlds] --enable-debug-gui --enable-sdk-log-levels --enable-udon-debug-logging`
///
/// On macOS, Obelisk installs a lightweight POSIX executable shim named `VRChat.exe`
/// (matching Unity's `.exe` file picker filter) inside Obelisk's Application Support
/// folder, registers it in Unity's `com.unity3d.UnityEditor5.x` preferences when unset,
/// and receives `obelisk://vrchat-sdk-launch` and `vrchat://...` deep links.
enum VRChatSDKBridge {
    private static let logger = Logger(subsystem: AppIdentity.storageIdentifier, category: "VRChatSDKBridge")

    static let vrchatAppID: UInt32 = 438100
    private static let unityEditorDomain = "com.unity3d.UnityEditor5.x"
    private static let unityClientPathKey = "VRC_installedClientPath"

    /// Directory inside Obelisk's Application Support holding the client shim and
    /// one-shot launch payload read by `game-runtime`'s Wine launcher.
    static var directoryURL: URL {
        AppIdentity.libraryDirectory.appendingPathComponent("vrchat-sdk", isDirectory: true)
    }

    /// Executable macOS shim passed to Unity's VRChat SDK "Installed Client Path".
    static var launcherShimURL: URL {
        directoryURL.appendingPathComponent("VRChat.exe")
    }

    /// One-shot JSON payload consumed by `crates/game-runtime/src/wine.rs`.
    static var pendingLaunchURL: URL {
        directoryURL.appendingPathComponent("pending-launch.json")
    }

    struct PendingLaunch: Codable, Sendable {
        let createdAtUnix: UInt64
        let arguments: [String]

        enum CodingKeys: String, CodingKey {
            case createdAtUnix = "created_at_unix"
            case arguments
        }

        var roomId: String? {
            for arg in arguments {
                guard let range = arg.range(of: "roomId=", options: .caseInsensitive) else { continue }
                let tail = arg[range.upperBound...]
                let value = tail.prefix { $0 != "&" }
                if !value.isEmpty { return String(value) }
            }
            return nil
        }

        var requestsNoVR: Bool {
            arguments.contains { $0.caseInsensitiveCompare("--no-vr") == .orderedSame }
        }
    }

    /// Ensures the `VRChat.exe` client shim exists and is executable, and wires up
    /// Unity's `VRC_installedClientPath` preference when it is unset or broken.
    static func ensureInstalled() {
        let fm = FileManager.default
        do {
            try fm.createDirectory(at: directoryURL, withIntermediateDirectories: true)
            let script = shimScriptContent()
            let existing = try? String(contentsOf: launcherShimURL, encoding: .utf8)
            if existing != script {
                try script.write(to: launcherShimURL, atomically: true, encoding: .utf8)
            }
            try fm.setAttributes([.posixPermissions: 0o755], ofItemAtPath: launcherShimURL.path)
        } catch {
            logger.error("Failed to install VRChat SDK launcher shim: \(error.localizedDescription)")
            return
        }

        configureUnityClientPathIfNeeded()
    }

    /// Points Unity's `VRC_installedClientPath` at Obelisk's shim when no valid
    /// client path is configured yet.
    static func configureUnityClientPathIfNeeded(force: Bool = false) {
        let shimPath = launcherShimURL.path
        guard let defaults = UserDefaults(suiteName: unityEditorDomain) else { return }
        if !force, let current = defaults.string(forKey: unityClientPathKey), !current.isEmpty {
            if current == shimPath || FileManager.default.fileExists(atPath: current) {
                return
            }
        }
        defaults.set(shimPath, forKey: unityClientPathKey)
        defaults.synchronize()
        logger.info("Configured Unity VRChat SDK client path -> \(shimPath)")
    }

    /// Reads the currently queued pending launch payload without removing it.
    static func peekPendingLaunch() -> PendingLaunch? {
        guard let data = try? Data(contentsOf: pendingLaunchURL) else { return nil }
        return try? JSONDecoder().decode(PendingLaunch.self, from: data)
    }

    /// Converts a direct `vrchat://...` URL (either from Unity's fallback URL launch
    /// or a browser deep link) into a one-shot `pending-launch.json` payload.
    @discardableResult
    static func writePendingLaunch(fromVRChatURL url: URL) -> PendingLaunch? {
        let raw = url.absoluteString
        guard raw.lowercased().hasPrefix("vrchat://") else { return nil }
        let stripped = String(raw.dropFirst("vrchat://".count))
        guard !stripped.isEmpty else { return nil }

        var args = ["--url=\(stripped)"]
        if stripped.localizedCaseInsensitiveContains("name=BuildAndRun") {
            args.append(contentsOf: [
                "--watch-worlds",
                "--enable-debug-gui",
                "--enable-sdk-log-levels",
                "--enable-udon-debug-logging",
            ])
        }
        return writePendingLaunch(arguments: args)
    }

    @discardableResult
    static func writePendingLaunch(arguments: [String]) -> PendingLaunch? {
        let payload = PendingLaunch(
            createdAtUnix: UInt64(Date().timeIntervalSince1970),
            arguments: arguments
        )
        do {
            try FileManager.default.createDirectory(at: directoryURL, withIntermediateDirectories: true)
            let data = try JSONEncoder().encode(payload)
            try data.write(to: pendingLaunchURL, options: .atomic)
            return payload
        } catch {
            logger.error("Failed to write pending VRChat SDK launch: \(error.localizedDescription)")
            return nil
        }
    }

    /// Zero-dependency POSIX shell shim invoked by Unity's `Process.Start(VRChat.exe, args)`.
    /// Writes `pending-launch.json` atomically and wakes Obelisk via `obelisk://vrchat-sdk-launch`.
    private static func shimScriptContent() -> String {
        """
        #!/bin/sh
        # Obelisk FX VRChat SDK World Build & Test launcher shim.
        # Managed automatically by Obelisk FX.
        set -eu

        DIR="$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)"
        TMP="$DIR/.pending-launch.$$.tmp"
        OUT="$DIR/pending-launch.json"
        NOW="$(/bin/date +%s)"

        json_escape() {
            /usr/bin/awk 'BEGIN {
                s = ARGV[1]
                gsub(/\\\\/, "\\\\\\\\", s)
                gsub(/"/, "\\\\\\"", s)
                gsub(/\\t/, "\\\\t", s)
                gsub(/\\r/, "\\\\r", s)
                gsub(/\\n/, "\\\\n", s)
                printf "%s", s
            }' "$1"
        }

        {
            printf '{"created_at_unix":%s,"arguments":[' "$NOW"
            first=1
            for arg in "$@"; do
                if [ "$first" -eq 0 ]; then
                    printf ','
                fi
                first=0
                printf '"%s"' "$(json_escape "$arg")"
            done
            printf ']}\\n'
        } > "$TMP"

        /bin/mv -f "$TMP" "$OUT"
        /usr/bin/open -g "obelisk://vrchat-sdk-launch"
        """
    }
}
