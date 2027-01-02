## Obelisk FX 0.7.2.3 更新内容

- **将基础 Voile 运行时锁定至已验证的 `v26.3.0-28`（修复 [#25](https://github.com/SpecialOperations/Obelisk/issues/25)）：** 为防止上游 Voile 测试版或未经验证的更新意外跳过 Obelisk FX 的 VR 图形/DXMT/Neptune 覆盖层，现将基础 Voile 锁定在已验证的 `v26.3.0-28` 并在设置中隐藏测试版开关（此前开启测试版的用户将自动切回稳定版）。Obelisk FX 自己的签名热更新仍会正常自动推送。
- **VR 实时渲染器日志改进：** 在 **VR → 高级 → 实时渲染器日志** 中支持多行文本选择与一键**复制日志**按钮，并自动将日志保存至 `VR/renderer.log`。
