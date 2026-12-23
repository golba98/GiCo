# Package managers

These files are templates. Nothing here is submitted anywhere. After a release is
published, fill in its version and checksums:

```sh
curl -fLO https://github.com/golba98/GiCo/releases/download/v0.5.0/SHA256SUMS
packaging/fill.sh 0.5.0 SHA256SUMS filled
```

**Homebrew.** Create a repository named `homebrew-tap`, copy `filled/gico.rb` to
`Formula/gico.rb` there and push it. Then this installs GiCo on macOS and Linux:

```sh
brew install golba98/tap/gico
```

It is a formula and not a cask, because macOS checks what a cask installs for a
signature from Apple, which GiCo does not have.

**winget.** On Windows, check the three files and try them:

```powershell
winget validate --manifest filled
winget settings --enable LocalManifestFiles   # once, as administrator
winget install --manifest filled
```

To offer GiCo to everybody, copy them to `manifests/g/golba98/GiCo/0.5.0/` in a fork
of [microsoft/winget-pkgs](https://github.com/microsoft/winget-pkgs) and open a pull
request. Remove `gico.rb` from the folder first.

What it would take to sign the Windows program is in [signing.md](signing.md).
