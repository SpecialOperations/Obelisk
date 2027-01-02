## Obelisk FX 0.7.2.1 更新内容

- **全面支持 8 种语言（macOS 与 Quest）：** 完成了所有 VR 设置、高级 VR、录制、悬浮桌面、Steam 创意工坊与通用设置界面的 8 语言本地化（**英语、日语、简体中文、德语、西班牙语、法语、意大利语、巴西葡萄牙语**），并同步推出支持 8 语言头显内菜单与 Quest 系统语言自动检测的 **[Obelisk VR v1.09-obelisk](https://github.com/SpecialOperations/VRmin/releases/tag/v1.09-obelisk)** 伴侣应用。
- **安全性加固（[#24](https://github.com/SpecialOperations/Obelisk/pull/24) — 感谢 [@penta2himajin](https://github.com/penta2himajin)）：**
  - **Ed25519 签名热更新与 Apple Developer ID 校验（`v0.1.24-metalfx`）：** `voile-lkd` 运行时覆盖层在线更新现采用仅限维护者本地密钥签名的 Ed25519 清单（`overlay-manifest.json.sig`），强制来源锁定与防降级校验，且全部 macOS arm64 覆盖层二进制文件均经 Apple Developer ID 签名并在安装时校验。
  - **Sparkle 更新加固：** 保持每日自动检查更新，但在**设置**中开启自动更新前会先征求确认，并在挂载磁盘映像前校验 EdDSA 签名（`SUVerifyUpdateBeforeExtraction`）。
  - **VR 网络信任加固：** Quest UDP 唤醒请求仅在已配对过头显后生效；ALVR 自动连接默认关闭（可手动点击**连接**或在受信任网络中开启）；Virtual Desktop 配对改为手动触发，无法读取 Streamer 密钥时仅绑定本地回环接口。
  - **商店凭据作用域收紧：** 将 `xbox.sock` 严格限制为当前运行游戏的 `MSAAppId` 与 `MSAFullTrust`（游戏退出时立即断开活动连接），并自动清理异常终止启动遗留的 Epic `ownership.bin` 令牌。
- **内置 Voile 覆盖层 `v0.1.24-metalfx`：** 包含 MetalFX 2× 帧生成全屏/`Cmd+Tab` 稳定性修复，以及 Windows 游戏内原生 macOS 中日韩输入法（IME）支持（感谢 [@Musdkar](https://github.com/Musdkar)）。
