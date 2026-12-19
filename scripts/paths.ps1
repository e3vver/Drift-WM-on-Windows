# Use stable source paths in Rust diagnostics shipped inside release binaries.
$cargoRoot = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $HOME '.cargo' }
$sourceRoot = Split-Path -Parent $PSScriptRoot
$env:CARGO_ENCODED_RUSTFLAGS = @(
    "--remap-path-prefix=$cargoRoot=/cargo",
    "--remap-path-prefix=$sourceRoot=/everwm",
    "--remap-path-prefix=$HOME=/home"
) -join [char]31
