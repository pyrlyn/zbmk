---
title: "Releasing zbmk"
tags:
  - zbmk
  - guide
---

# Releasing zbmk

The version has one source: `version` in [`Cargo.toml`](../Cargo.toml). The first
release is `0.1.0`. There is no tag on `main` until a GitHub Release is
published.

## Archives

Each release attaches one archive per CI target, plus checksums:

| Asset | Target |
| --- | --- |
| `zbmk-v<version>-macos-aarch64.tar.gz` | macOS Apple Silicon |
| `zbmk-v<version>-linux-x86_64.tar.gz` | Linux x86_64 (gnu) |
| `zbmk-v<version>-windows-x86_64.zip` | Windows x86_64 (MSVC) |
| `<asset>.sha256` | SHA-256 of that archive |
| `SHA256SUMS` | All of the checksums in one file |

The `{os}-{arch}` form (`macos-aarch64`, `linux-x86_64`, `windows-x86_64`) is
ketch's canonical target string and is also what mise's `github` backend scores
out of the box (`macos`/`linux`/`windows` plus `aarch64`/`x86_64`). There is no
macOS Intel archive and no Linux aarch64 archive in this release; CI does not
build those targets.

Each archive contains a single top-level directory named after the archive
stem, with the `zbmk` binary (`zbmk.exe` on Windows), `README.md` and
`CHANGELOG.md`.

## Cutting a release

GitHub Actions on the pyrlyn organisation may be blocked by billing. When the
workflow cannot run, build the host archive locally (macOS Apple Silicon on
this machine) with `just package` and stop; do not invent the other platforms'
checksums.

When Actions can run, from `main` after this documentation is merged:

1. Confirm `Cargo.toml` holds the version you want to ship and that
   `CHANGELOG.md` has a matching section.
2. Run the `release` workflow (`workflow_dispatch`) with `dry-run` left on.
   It must be started from `main`. It builds the three archives and uploads
   them as artifacts; it does not create a tag or a GitHub Release.
3. Review the artifacts.
4. Re-run the workflow with `dry-run` off. It opens a **draft** GitHub
   Release for `v<version>` targeting that `main` commit, with the archives
   attached. Publishing the draft is what creates the tag and makes the
   assets installable. Do not push a tag from a laptop, and do not use
   `--admin` or a force-push.

`just package` (or `mise run package`) builds only the host archive under
`dist/`, with the same name and layout the workflow uses.

## After the GitHub Release is published

Installers that point at release URLs can be finished only after the assets
exist. Do not invent a `url` or a `sha256`.

### Homebrew (`pyrlyn/homebrew-tap`)

Add `Formula/zbmk.rb` in a pull request on
[pyrlyn/homebrew-tap](https://github.com/pyrlyn/homebrew-tap), filling the
checksums from `SHA256SUMS` of the published release. The formula should look
like this, with the `sha256` values replaced by the real ones:

```ruby
class Zbmk < Formula
  desc "Benchmark framework for any CLI"
  homepage "https://github.com/pyrlyn/zbmk"
  version "0.1.0"

  on_macos do
    on_arm do
      url "https://github.com/pyrlyn/zbmk/releases/download/v0.1.0/zbmk-v0.1.0-macos-aarch64.tar.gz"
      sha256 "REPLACE_WITH_SHA256_FROM_RELEASE"
    end
  end

  on_linux do
    on_intel do
      url "https://github.com/pyrlyn/zbmk/releases/download/v0.1.0/zbmk-v0.1.0-linux-x86_64.tar.gz"
      sha256 "REPLACE_WITH_SHA256_FROM_RELEASE"
    end
  end

  def install
    bin.install "zbmk"
  end

  test do
    system bin/"zbmk", "--version"
  end
end
```

Also list `brew install zbmk` in that repository's README. Do not merge the
tap pull request until the URLs resolve and `brew install zbmk` has been
tried against the published assets.

Users then install with:

```sh
brew tap pyrlyn/tap
brew install zbmk
zbmk --version
```

### ketch (`pyrlyn/ketch-registry`)

The registry entry is `zbmk/ketch.toml` with `source = "github:pyrlyn/zbmk"`
and include patterns for the three archive names above. ketch can also install
from the repository alone (`ketch install pyrlyn/zbmk`) once the assets are
published, because it scores the canonical `{os}-{arch}` names without a
manifest. The registry entry is what `ketch install zbmk` and `ketch info
zbmk` resolve through.

```sh
ketch install zbmk
zbmk --version
```

### mise

No shorthand is required. mise's `github` backend picks the asset from the
release:

```sh
mise use -g github:pyrlyn/zbmk
zbmk --version
```

Pin a version with `mise use -g github:pyrlyn/zbmk@0.1.0` (the tag without the
leading `v`).

An entry in the [jdx/mise registry](https://github.com/jdx/mise) would only
add the shorthand `mise use zbmk`. mise does not accept external pull
requests; a proposal has to be a Discussion, and new tools are expected to
have thousands of GitHub stars. zbmk does not meet that bar, so the
supported command is `github:pyrlyn/zbmk`. The entry text, if it is ever
proposed, is:

```toml
backends = ["github:pyrlyn/zbmk"]
bins = ["zbmk"]
description = "Benchmark framework for any CLI"
test = { cmd = "zbmk --version", expected = "{{version}}" }
```

Discussion title: `registry: add zbmk (github:pyrlyn/zbmk)`. Include a
Popularity section with current stars, forks and the latest release date, and
do not open the Discussion until those numbers justify it.

## Verify an install

```sh
zbmk --version          # zbmk 0.1.0
zbmk --help
zbmk validate SUITE     # any suite file; from a clone, suites/cli.toml
```
