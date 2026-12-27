package ci

import (
	"github.com/pyrlyn/ci/pipeline"
	shared "github.com/pyrlyn/ci/steps"
)

// zbmk CI: fmt, clippy with -D warnings, the tests and a smoke run of the CLI example suite.
// Order: fmt and clippy on Linux, then the Linux x86_64 tests, then macOS arm64 and Windows x86_64
// in parallel; a failed job stops the rest. macOS and Windows run fmt and clippy too.
// A pull request starts CI once, when it is opened or marked ready for review; drafts and later
// pushes start nothing. Comment `/ci` or `run ci` on the pull request to run it for the last commit
// (ci-command.yml). `manual-result` copies the result of such a run to the commit.
// Windows is supported: process trees are job objects, CPU and peak RSS come from GetProcessTimes
// and GetProcessMemoryInfo. Self-contained on purpose: the shared pyrlyn/ci ci-rust.yml on `main`
// currently fails to load ("workflow file issue"), so nothing here depends on it.
workflows: ci: {
	name: "ci"
	on: {
		push: branches: ["main"]
		pull_request: {
			branches: ["main", "feat/zbmk-v1", "feat/four-engines", "feat/ttfb", "feat/http-request-duration", "feat/n2n", "feat/tests"]
			types:    pipeline.#PullRequestTypes
		}
		workflow_dispatch: null
	}

	// A pull request and the manual runs on its branch share a group, so a new run replaces the old one.
	concurrency: pipeline.#Concurrency & {#push: "ref", "cancel-in-progress": "${{ github.event_name != 'push' }}"}
	permissions: contents: "read"
	env: CARGO_TERM_COLOR: "always"
	jobs: {
		workflows: pipeline.#Generated
		lint: {
			if:                pipeline.#NotDraft
			"runs-on":         "ubuntu-latest"
			"timeout-minutes": 15
			steps: [{
				uses: shared.#Actions.checkout.ref
			}, {
				// mise.toml is the pin for Rust, just, wasm-tools, wasmtime and (on Linux) mold.
				uses: shared.#Actions.mise.ref
				with: version: "2026.11.14"
			}, {
				uses: shared.#Actions.rustCache.ref
			}, {
				name: "Check the Rust version"
				run:  #"mise exec -- rustc --version | grep -F "rustc 1.100.0""#
			}, {
				name: "Format"
				run:  "mise exec -- cargo fmt --check"
			}, {
				name: "Clippy"
				run:  "mise exec -- cargo clippy --all-targets --locked -- -D warnings"
			}]
		}
		"x86_64-unknown-linux-gnu": {
			name:              "x86_64-unknown-linux-gnu"
			needs:             ["workflows", "lint"]
			"runs-on":         "ubuntu-latest"
			"timeout-minutes": 30
			steps: [{
				uses: shared.#Actions.checkout.ref
			}, {
				uses: shared.#Actions.mise.ref
				with: version: "2026.11.14"
			}, {
				uses: shared.#Actions.rustCache.ref
			}, {
				name: "Check the Rust version"
				run:  #"mise exec -- rustc --version | grep -F "rustc 1.100.0""#
			}, {
				name: "Test"
				run:  "mise exec -- cargo test --all-targets --locked"
			}, {
				name: "Smoke run (suites/cli.toml)"
				run:  "mise run bench -- cli --out target/zbmk-smoke"
			}, {
				name: "Validate the four-engines suite"
				run:  "mise exec -- cargo run --locked -- validate suites/four-engines.toml"
			}]
		}

		// Starts only after Linux is green. The two jobs run in parallel; one failure cancels the other.
		"after-linux": {
			needs:             ["x86_64-unknown-linux-gnu"]
			name:              "${{ matrix.target }}"
			"runs-on":         "${{ matrix.runner }}"
			"timeout-minutes": 30
			strategy: {
				"fail-fast": true
				matrix: include: [{
					runner: "macos-26"
					target: "aarch64-apple-darwin"
				}, {
					runner: "windows-latest"
					target: "x86_64-pc-windows-msvc"
				}]
			}
			steps: [{
				uses: shared.#Actions.checkout.ref
			}, {
				uses: shared.#Actions.mise.ref
				with: version: "2026.11.14"
			}, {
				uses: shared.#Actions.rustCache.ref
			}, {
				name:  "Check the Rust version"
				shell: "bash"
				run:   #"mise exec -- rustc --version | grep -F "rustc 1.100.0""#
			}, {
				name:  "Format"
				shell: "bash"
				run:   "mise exec -- cargo fmt --check"
			}, {
				name:  "Clippy"
				shell: "bash"
				run:   "mise exec -- cargo clippy --all-targets --locked -- -D warnings"
			}, {
				name:  "Test"
				shell: "bash"
				run:   "mise exec -- cargo test --all-targets --locked"
			}, {
				name:  "Smoke run (suites/cli.toml)"
				shell: "bash"
				run:   "mise run bench -- cli --out target/zbmk-smoke"
			}, {
				name:  "Validate the four-engines suite"
				shell: "bash"
				run:   "mise exec -- cargo run --locked -- validate suites/four-engines.toml"
			}]
		}
		"manual-result": pipeline.#ManualResult & {needs: ["workflows", "lint", "x86_64-unknown-linux-gnu", "after-linux"]}
	}
}
