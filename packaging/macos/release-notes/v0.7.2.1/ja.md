## Obelisk FX 0.7.2.1 の新機能

- **8言語フルローカライズ（macOS・Quest 両対応）：** VR設定、詳細VR設定、録画、オーバーレイ、Steam Workshop、設定画面のすべてのUIを**英語・日本語・簡体字中国語・ドイツ語・スペイン語・フランス語・イタリア語・ブラジルポルトガル語**に対応。Quest 側のコンパニオンアプリ **[Obelisk VR v1.09-obelisk](https://github.com/SpecialOperations/VRmin/releases/tag/v1.09-obelisk)** も8言語メニューおよび Quest システム言語の自動検出に対応しました。
- **セキュリティ強化（[#24](https://github.com/SpecialOperations/Obelisk/pull/24) — [@penta2himajin](https://github.com/penta2himajin) 氏に感謝）：**
  - **Ed25519 署名付きライブオーバーレイ更新＆Apple Developer ID 検証（`v0.1.24-metalfx`）：** `voile-lkd` のライブ更新をメンテナー限定の Ed25519 マニフェスト署名（`overlay-manifest.json.sig`）・配布元URL固定・ダウングレード防止で暗号学的に検証し、すべての macOS arm64 オーバーレイバイナリを Apple Developer ID 署名＋インストール時検証に対応しました。
  - **Sparkle アップデート強化：** 毎日の自動更新チェックは維持しつつ、設定で自動更新を有効にしない限りダウンロード／インストール前に確認を表示し、ディスクイメージ展開前に EdDSA 署名を検証（`SUVerifyUpdateBeforeExtraction`）します。
  - **VR ネットワーク信頼性の強化：** Quest の UDP ウェイク要求はペアリング済みヘッドセットがある場合に限定し、ALVR 自動接続はデフォルトでオフ（信頼できるネットワークでのみ有効化、または「接続」をクリック）、Virtual Desktop のペアリングはオプトイン方式＋Streamer キー未取得時はループバック限定バインドにしました。
  - **ストア認証情報のスコープ制限：** `xbox.sock` を実行中ゲームの `MSAAppId`・`MSAFullTrust` のみに制限し（終了時に開いている接続を即切断）、強制終了時に残った古い Epic の `ownership.bin` トークンを自動削除します。
- **Voile オーバーレイ `v0.1.24-metalfx` 同梱：** MetalFX 2倍フレーム生成のフルスクリーン／`Cmd+Tab` 安定性修正、および Windows ゲームでの日本語・中国語・韓国語入力向けネイティブ macOS IME 対応（[@Musdkar](https://github.com/Musdkar) 氏に感謝）を含みます。
