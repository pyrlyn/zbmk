package ci

import (
	shared "github.com/pyrlyn/ci/steps"
)

// Build installable archives for a zbmk release.
//
// Asset names use ketch's canonical {os}-{arch} form, which mise's github
// backend also scores without extra options:
//   zbmk-v<version>-macos-aarch64.tar.gz
//   zbmk-v<version>-linux-x86_64.tar.gz
//   zbmk-v<version>-windows-x86_64.zip
//
// Start this workflow from main. dry-run (the default) builds the archives
// and uploads them as Actions artifacts. Turning dry-run off opens a DRAFT
// GitHub Release; publishing the draft creates the tag. Do not push tags
// from a laptop.
//
// GitHub Actions on the pyrlyn organisation may be blocked by billing. When
// the workflow cannot run, `just package` builds the host archive only.
workflows: release: {
	name: "release"
	on: workflow_dispatch: inputs: "dry-run": {
		description: "Build archives only; do not create a GitHub Release."
		type:        "boolean"
		required:    false
		default:     true
	}
	permissions: contents: "read"
	concurrency: {
		group:                "release"
		"cancel-in-progress": false
	}
	jobs: {
		checks: {
			name:              "checks"
			"runs-on":         "ubuntu-latest"
			"timeout-minutes": 15
			outputs: {
				version:   "${{ steps.version.outputs.version }}"
				tag:       "${{ steps.version.outputs.tag }}"
				"dry-run": "${{ steps.version.outputs.dry-run }}"
			}
			steps: [{
				uses: shared.#Actions.checkout.ref
				with: {
					"fetch-depth":         0
					"persist-credentials": false
				}
			}, {
				name: "Ref"
				run: """
					[ "$GITHUB_REF" = "refs/heads/main" ] || {
					  echo "::error title=release::run from main, not $GITHUB_REF"
					  exit 1
					}

					"""
			}, {
				id:   "version"
				name: "Version from Cargo.toml"
				env: DRY_RUN: "${{ inputs.dry-run }}"
				run: """
					set -euo pipefail
					version="$(sed -n 's/^version = "\\([^"]*\\)"/\\1/p' Cargo.toml | head -n1)"
					[[ "$version" =~ ^[0-9]+\\.[0-9]+\\.[0-9]+$ ]] || {
					  echo "::error::cannot parse version from Cargo.toml: '$version'"
					  exit 1
					}
					tag="v$version"
					if git rev-parse -q --verify "refs/tags/$tag" >/dev/null; then
					  echo "::error::tag $tag already exists"
					  exit 1
					fi
					# workflow_dispatch booleans arrive as the strings true or false.
					dry_run=true
					if [ "$DRY_RUN" = "false" ]; then dry_run=false; fi
					echo "version=$version" >> "$GITHUB_OUTPUT"
					echo "tag=$tag" >> "$GITHUB_OUTPUT"
					echo "dry-run=$dry_run" >> "$GITHUB_OUTPUT"
					echo "### $tag (dry-run: $dry_run)" >> "$GITHUB_STEP_SUMMARY"

					"""
			}]
		}
		build: {
			name:              "build ${{ matrix.plat }}"
			needs:             ["checks"]
			"runs-on":         "${{ matrix.runner }}"
			"timeout-minutes": 45
			env: {
				VERSION:     "${{ needs.checks.outputs.version }}"
				TAG:         "${{ needs.checks.outputs.tag }}"
				PLAT:        "${{ matrix.plat }}"
				ARCHIVE_EXT: "${{ matrix.ext }}"
			}
			strategy: {
				"fail-fast": false
				matrix: include: [{
					runner: "macos-26"
					plat:   "macos-aarch64"
					ext:    "tar.gz"
				}, {
					runner: "ubuntu-latest"
					plat:   "linux-x86_64"
					ext:    "tar.gz"
				}, {
					runner: "windows-latest"
					plat:   "windows-x86_64"
					ext:    "zip"
				}]
			}
			steps: [{
				uses: shared.#Actions.checkout.ref
				with: "persist-credentials": false
			}, {
				uses: shared.#Actions.mise.ref
			}, {
				uses: shared.#Actions.rustCache.ref
			}, {
				name:  "Build"
				shell: "bash"
				run:   "mise exec -- cargo build --locked --profile dist"
			}, {
				name:  "Smoke test"
				shell: "bash"
				run: """
					set -euo pipefail
					bin=target/dist/zbmk
					if [ -f target/dist/zbmk.exe ]; then bin=target/dist/zbmk.exe; fi
					out="$("$bin" --version)"
					echo "$out"
					expected="zbmk $VERSION"
					[ "$out" = "$expected" ] || {
					  echo "::error::$bin --version was '$out', expected '$expected'"
					  exit 1
					}

					"""
			}, {
				name:  "Package"
				shell: "bash"
				run: """
					set -euo pipefail
					name="zbmk-$TAG-$PLAT"
					stage="$RUNNER_TEMP/stage/$name"
					mkdir -p "$stage" "$RUNNER_TEMP/dist"
					bin=target/dist/zbmk
					if [ -f target/dist/zbmk.exe ]; then bin=target/dist/zbmk.exe; fi
					cp "$bin" "$stage/"
					cp README.md CHANGELOG.md "$stage/"
					if [ "$ARCHIVE_EXT" = zip ]; then
					  # bsdtar on the Windows runner: GNU tar would treat a Windows
					  # path as host:path, so the archive name is relative.
					  (
					    cd "$RUNNER_TEMP/stage"
					    tar -a -cf "$RUNNER_TEMP/dist/$name.zip" "$name"
					  )
					  artifact="$name.zip"
					else
					  tar -C "$RUNNER_TEMP/stage" -czf "$RUNNER_TEMP/dist/$name.tar.gz" "$name"
					  artifact="$name.tar.gz"
					fi
					cd "$RUNNER_TEMP/dist"
					if command -v sha256sum >/dev/null; then sha256sum "$artifact" > "$artifact.sha256"
					else shasum -a 256 "$artifact" > "$artifact.sha256"; fi
					cat "$artifact.sha256"

					"""
			}, {
				uses: shared.#Actions.uploadArtifact.ref
				with: {
					name:                "release-${{ matrix.plat }}"
					path:                "${{ runner.temp }}/dist"
					"if-no-files-found": "error"
				}
			}]
		}
		release: {
			name:              "draft release"
			needs:             ["checks", "build"]
			if:                "${{ needs.checks.outputs.dry-run != 'true' }}"
			"runs-on":         "ubuntu-latest"
			"timeout-minutes": 15
			permissions: contents: "write"
			env: {
				TAG:      "${{ needs.checks.outputs.tag }}"
				VERSION:  "${{ needs.checks.outputs.version }}"
				GH_TOKEN: "${{ github.token }}"
			}
			steps: [{
				uses: shared.#Actions.checkout.ref
				with: "persist-credentials": false
			}, {
				uses: shared.#Actions.downloadArtifact.ref
				with: {
					pattern:          "release-*"
					path:             "dist"
					"merge-multiple": true
				}
			}, {
				name: "Draft release"
				run: """
					set -euo pipefail
					(cd dist && cat ./*.sha256 > SHA256SUMS && cat SHA256SUMS)
					# Keep the notes as the matching CHANGELOG section, not the heading line.
					notes="$(awk -v ver="$VERSION" '
					  $0 == "## " ver {keep=1; next}
					  keep && /^## / {exit}
					  keep {print}
					' CHANGELOG.md | sed '1{/^$/d;}')"
					[ -n "$notes" ] || {
					  echo "::error::no CHANGELOG.md section for $VERSION"
					  exit 1
					}
					printf '%s\\n' "$notes" > "$RUNNER_TEMP/notes.md"
					gh release create "$TAG" -R "$GITHUB_REPOSITORY" --draft --latest=false \\
					  --target "$GITHUB_SHA" --title "zbmk $VERSION" --notes-file "$RUNNER_TEMP/notes.md" \\
					  dist/*.tar.gz dist/*.zip dist/*.sha256 dist/SHA256SUMS
					echo "Draft release $TAG created on $GITHUB_SHA; publish it by hand after review (that creates the tag)." >> "$GITHUB_STEP_SUMMARY"

					"""
			}]
		}
	}
}
