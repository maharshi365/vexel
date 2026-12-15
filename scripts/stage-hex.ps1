param(
    [Parameter(Mandatory)][string]$HexSource,
    [string]$HexBin,
    [ValidateSet("debug","release")][string]$Profile = "debug"
)
$ErrorActionPreference = "Stop"
if (!$HexBin) {
    $HexBin = Split-Path (Get-Process hex | Select-Object -First 1 -ExpandProperty Path)
}
$target = Join-Path $PSScriptRoot "../target/$Profile/hex"
$files = @(
    (Join-Path $HexBin "hex.com")
    (Join-Path $HexBin "hex.exe")
    (Join-Path $HexSource "LICENSE")
    (Join-Path $HexSource "THIRD_PARTY_NOTICES.md")
)
foreach ($file in $files) {
    if (!(Test-Path -LiteralPath $file -PathType Leaf)) { throw "Missing $file" }
}
New-Item -ItemType Directory -Force $target | Out-Null
Copy-Item -LiteralPath $files -Destination $target
