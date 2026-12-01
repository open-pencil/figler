defmodule Figler.Native.Module do
  @moduledoc """
  Rustler module for Figler native decoders and scene queries.

  A Hex install downloads the precompiled library for its target from the
  release on GitHub. A Git checkout, including a worktree or a Git
  dependency, builds from source, as does setting `FIGLER_BUILD=1`.
  """

  version = Mix.Project.config()[:version]
  source_root = Path.expand("../../..", __DIR__)

  use RustlerPrecompiled,
    otp_app: :figler,
    crate: "figler_native",
    path: "native",
    base_url: "https://github.com/open-pencil/figler/releases/download/v#{version}",
    force_build:
      File.exists?(Path.join(source_root, ".git")) or
        System.get_env("FIGLER_BUILD") in ["1", "true"],
    targets: ~w(
      aarch64-apple-darwin
      aarch64-unknown-linux-gnu
      x86_64-apple-darwin
      x86_64-pc-windows-msvc
      x86_64-unknown-linux-gnu
      x86_64-unknown-linux-musl
    ),
    version: version

  use Figler.Native.GeneratedStubs
end
