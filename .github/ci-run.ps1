$ErrorActionPreference = 'Continue'
New-Item -ItemType Directory -Force out | Out-Null
$a = Get-Content .github/ci-args.json -Raw | ConvertFrom-Json
$need = @('--lib'); if ($a.reg) { $need += @('--test','regression') }
cmd /c "cargo test --no-run $($need -join ' ') 2>&1" | Out-File -Encoding utf8 out/build.txt
if ($LASTEXITCODE -ne 0) { exit 1 }
function RunFilters($target, $filters, $file) {
  # each filter is its own process, so that a crash loses only that filter
  foreach ($f in $filters) {
    $flt = if ($f -eq 'all') { '' } else { $f }
    "===== $f" | Out-File -Append -Encoding utf8 $file
    cmd /c "cargo test $target -- --test-threads=1 $flt 2>&1" | Out-File -Append -Encoding utf8 $file
  }
}
if ($a.lib) { RunFilters '--lib' ($a.lib -split '\s+') out/lib.txt }
if ($a.reg) { RunFilters '--test regression' ($a.reg -split '\s+') out/regression.txt }
if ($a.gallery) {
  $env:AM_LIGHT_GALLERY_DIR = (Resolve-Path out).Path + '\png'
  $env:AM_LIGHT_GALLERY_SCENES = if ($a.gallery -eq 'all') { '' } else { $a.gallery -replace '\s+', ',' }
  foreach ($kv in ($a.env -split '\s+')) { if ($kv) { $k,$v = $kv -split '=',2; Set-Item "env:AM_LIGHT_GALLERY_$k" $v } }
  cmd /c "cargo test --lib ui_gallery -- --ignored --nocapture --test-threads=1 2>&1" | Out-File -Encoding utf8 out/gallery.txt
}
exit 0
