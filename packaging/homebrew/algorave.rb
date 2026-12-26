# Homebrew Cask template for Algorave on Apple Silicon macOS.
#
# Release maintainer: set `version` to the GitHub release tag (without leading `v`)
# and `sha256` to the `algorave-macos-arm64.tar.gz` digest from that release's SHA256SUMS.
cask "algorave" do
  version "0.3.2"
  sha256 "__SHA256_MACOS_ARM64__"

  url "https://github.com/ferdousbhai/algorave/releases/download/v#{version}/algorave-macos-arm64.tar.gz",
      verified: "github.com/ferdousbhai/algorave/"
  name "Algorave"
  desc "Native live-coding Strudel music studio with Web Audio and a continuous AI DJ"
  homepage "https://github.com/ferdousbhai/algorave"

  depends_on arch: :arm64
  depends_on macos: ">= :sequoia"

  app "Algorave.app"
  binary "#{appdir}/Algorave.app/Contents/Helpers/algorave"

  caveats <<~EOS
    Algorave.app bundles the native SwiftUI studio, embedded Strudel Web Audio engine,
    and the `algorave` CLI helper.

    1. Launch the studio:
         algorave open
    2. Install the coding-agent skill (Antigravity, Claude Code, Codex, Ghost):
         algorave skill install
    3. Optional local AI DJ:
       Start LiteRT-LM on 127.0.0.1:9379 or any local OpenAI-compatible server
       (ALGORAVE_LLM_URL / LITERT_LM_BASE_URL / LLAMA_BASE_URL), or install `agy`,
       `claude`, or `codex` in PATH. Offline curated presets work with zero setup.
  EOS

  zap trash: [
    "~/.cache/algorave",
    "~/.local/share/algorave",
    "~/Library/Preferences/com.ferdousbhai.Algorave.plist",
  ]
end
