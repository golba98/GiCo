class Gico < Formula
  desc "Turns plain English into a checked shell command"
  homepage "https://github.com/golba98/GiCo"
  version "@VERSION@"
  license all_of: ["MIT", "Apache-2.0"]

  on_macos do
    on_arm do
      url "@URL@/gico-macos-aarch64.tar.gz"
      sha256 "@SHA256 gico-macos-aarch64.tar.gz@"
    end
    on_intel do
      url "@URL@/gico-macos-x86_64.tar.gz"
      sha256 "@SHA256 gico-macos-x86_64.tar.gz@"
    end
  end

  on_linux do
    on_arm do
      url "@URL@/gico-linux-aarch64.tar.gz"
      sha256 "@SHA256 gico-linux-aarch64.tar.gz@"
    end
    on_intel do
      url "@URL@/gico-linux-x86_64.tar.gz"
      sha256 "@SHA256 gico-linux-x86_64.tar.gz@"
    end
  end

  def install
    bin.install "gico"
    pkgshare.install "licenses", "NOTICE.md"
    generate_completions_from_executable(bin/"gico", "completions")
  end

  def caveats
    <<~EOS
      GiCo needs a model. With Ollama (https://ollama.com):
        ollama pull qwen2.5-coder:0.5b
        gico setup --zsh
    EOS
  end

  test do
    assert_match version.to_s, shell_output("#{bin}/gico --version")
    # This only checks the command. It runs nothing.
    assert_match "verdict: blocked", shell_output("#{bin}/gico verify 'cat missing.txt'", 1)
  end
end
