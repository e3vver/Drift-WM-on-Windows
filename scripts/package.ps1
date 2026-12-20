param([string]$Compiler = "makensis.exe")
$ErrorActionPreference="Stop"
Set-Location (Split-Path -Parent $PSScriptRoot)
$version="0.2.6"
$base="EverWM-$version"
$null=New-Item -ItemType Directory -Force -Path dist,target
. "$PSScriptRoot\paths.ps1"
cargo build --release --locked
if ($LASTEXITCODE) {throw 'Rust build failed'}
python scripts/notices.py
if ($LASTEXITCODE) {throw 'License generation failed'}
if ((Get-Item target/release/EverWM.exe).VersionInfo.ProductVersion -ne $version) {throw 'Check version resources'}
$stage=Join-Path $PWD "target\package"
if(Test-Path -LiteralPath $stage){
    $existing=(Get-Item -LiteralPath $stage)
    if ($existing.LinkType -or $existing.FullName -ne (Join-Path $PWD "target\package")){throw 'Unexpected staging path'}
    Remove-Item -LiteralPath $existing.FullName -Recurse -Force
}
$null=New-Item -ItemType Directory -Path $stage
Copy-Item -LiteralPath target/release/EverWM.exe,LICENSE,README.md,docs,licenses -Destination $stage -Recurse
$remove=foreach ($subdir in 'docs','licenses'){
    foreach ($file in (Get-ChildItem -LiteralPath "$stage\$subdir" -File)){
        if ($file.Name -notmatch '^[A-Za-z0-9_ .-]+$') {throw "Unexpected file name $($file.Name)"}
        'Delete "$INSTDIR\'+$subdir+'\'+$file.Name+'"'
    }
}
$remove | Set-Content -Encoding ASCII target/remove-files.nsh
$zip="dist\$base-Portable-x64.zip"
$setup="dist\$base-Setup-x64.exe"
Compress-Archive -Path "$stage\*" -DestinationPath $zip -CompressionLevel Optimal -Force
& $Compiler /V2 /INPUTCHARSET UTF8 installer/EverWM.nsi
if ($LASTEXITCODE) {throw 'NSIS build failed'}
$results=foreach ($f in $zip,$setup) {
    $hash=Get-FileHash -LiteralPath $f -Algorithm SHA256
    $hash.Hash.ToLowerInvariant()+'  '+(Split-Path -Leaf $hash.Path)
}
$results | Set-Content "dist\SHA256SUMS.txt" -Encoding ASCII
python scripts/check_package.py
if ($LASTEXITCODE) {throw 'Release verification failed'}
$results
