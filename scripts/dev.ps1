param(
  [Parameter(Position = 0)]
  [string]$Command = "help",
  [Parameter(ValueFromRemainingArguments = $true)]
  [string[]]$Rest
)

$ErrorActionPreference = "Stop"
$Root = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$TargetWarnBytes = 12GB

function Add-CargoBinToPath {
  $cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $HOME ".cargo" }
  $bin = Join-Path $cargoHome "bin"
  if ($env:Path -notlike "*$bin*") {
    $env:Path = "$bin;$env:Path"
  }
}

function Get-CargoConfigPath {
  $cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $HOME ".cargo" }
  return (Join-Path $cargoHome "config.toml")
}

function Get-SccacheCacheDir {
  if ($env:SCCACHE_DIR) { return $env:SCCACHE_DIR }
  return (Join-Path $env:LOCALAPPDATA "Mozilla\sccache\cache")
}

function Enable-UserCargoSccache {
  $cfg = Get-CargoConfigPath
  New-Item -ItemType Directory -Force -Path (Split-Path $cfg) | Out-Null
  $src = if (Test-Path $cfg) { Get-Content -Raw -Path $cfg } else { "" }

  $lines = [System.Collections.Generic.List[string]]::new()
  foreach ($line in ($src -split "`r?`n")) {
    $s = $line.Trim()
    if ($s.StartsWith("rustc-wrapper") -or $s.StartsWith("incremental") -or $s.StartsWith("rustflags")) {
      continue
    }
    $lines.Add($line)
  }
  while ($lines.Count -gt 0 -and $lines[$lines.Count - 1].Trim() -eq "") {
    $lines.RemoveAt($lines.Count - 1)
  }

  $out = [System.Collections.Generic.List[string]]::new()
  $section = ""
  $hasBuild = $false
  $hasTarget = $false
  foreach ($line in $lines) {
    $s = $line.Trim()
    if ($s.StartsWith("[") -and $s.EndsWith("]")) {
      $section = $s
      if ($s -eq "[build]") { $hasBuild = $true }
      if ($s -eq "[target.x86_64-pc-windows-msvc]") { $hasTarget = $true }
      $out.Add($line)
      if ($s -eq "[build]") {
        $out.Add('rustc-wrapper = "sccache"')
        $out.Add("incremental = false")
      }
      if ($s -eq "[target.x86_64-pc-windows-msvc]") {
        $out.Add('rustflags = ["-C", "linker=rust-lld"]')
      }
      continue
    }
    if ($s -ne "") { $out.Add($line) } elseif ($out.Count -gt 0 -and $out[$out.Count - 1].Trim() -ne "") { $out.Add("") }
  }

  if (-not $hasBuild) {
    if ($out.Count -gt 0) { $out.Add("") }
    $out.Add("[build]")
    $out.Add('rustc-wrapper = "sccache"')
    $out.Add("incremental = false")
  }
  if (-not $hasTarget) {
    if ($out.Count -gt 0) { $out.Add("") }
    $out.Add("[target.x86_64-pc-windows-msvc]")
    $out.Add('rustflags = ["-C", "linker=rust-lld"]')
  }

  $utf8NoBom = [System.Text.UTF8Encoding]::new($false)
  [System.IO.File]::WriteAllText($cfg, (($out -join "`n").TrimEnd() + "`n"), $utf8NoBom)
}

function Invoke-Cmd([scriptblock]$Block) {
  & $Block
  if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
}

function Ensure-Tools {
  Add-CargoBinToPath
  if (-not (Get-Command sccache -ErrorAction SilentlyContinue)) {
    Write-Host "==> Installing sccache via cargo install sccache..."
    Invoke-Cmd { cargo install sccache }
  }
  if (-not (Get-Command cargo-nextest -ErrorAction SilentlyContinue)) {
    Write-Host "==> Installing cargo-nextest via cargo install cargo-nextest..."
    Invoke-Cmd { cargo install cargo-nextest }
  }
  Add-CargoBinToPath
  Enable-UserCargoSccache
  Write-Host "sccache: $(sccache --version)"
  Write-Host "nextest: $(cargo nextest --version)"
  Write-Host "enabled rustc-wrapper=sccache, incremental=false and linker=rust-lld in $(Get-CargoConfigPath)"
}

function Ensure-BuildTools {
  Add-CargoBinToPath
  if (-not $env:CARGO_INCREMENTAL) { $env:CARGO_INCREMENTAL = "0" }
  if (-not (Get-Command sccache -ErrorAction SilentlyContinue)) {
    Write-Host "==> sccache missing; running cargo install sccache..."
    Invoke-Cmd { cargo install sccache }
    Add-CargoBinToPath
  }
  Enable-UserCargoSccache
}

function Ensure-UiDeps {
  if (-not (Test-Path (Join-Path $Root "apps\desktop-ui\node_modules"))) {
    Write-Host "==> Installing desktop UI dependencies (npm ci)..."
    Push-Location (Join-Path $Root "apps\desktop-ui")
    try { Invoke-Cmd { npm ci } } finally { Pop-Location }
  }
}

function Invoke-BuildUi {
  Ensure-UiDeps
  Push-Location (Join-Path $Root "apps\desktop-ui")
  try { Invoke-Cmd { npm run build } } finally { Pop-Location }
}

function Invoke-BuildGateway {
  Push-Location $Root
  try {
    Ensure-BuildTools
    Invoke-Cmd { cargo build --locked -p zenpie-gateway --bin zenpie }
  } finally { Pop-Location }
}

function Invoke-BuildAll {
  Invoke-BuildUi
  Push-Location $Root
  try {
    Ensure-BuildTools
    Invoke-Cmd { cargo build --locked -p zenpie-gateway --bin zenpie -p zenpie-gui --bin zenpie-gui }
  } finally { Pop-Location }
}

function Invoke-Test {
  Push-Location $Root
  try {
    Ensure-BuildTools
    Add-CargoBinToPath
    if (Get-Command cargo-nextest -ErrorAction SilentlyContinue) {
      Invoke-Cmd { cargo nextest run --workspace --locked --no-fail-fast --status-level fail --final-status-level pass }
    } else {
      Write-Host "==> cargo-nextest missing; running cargo install cargo-nextest..."
      Invoke-Cmd { cargo install cargo-nextest }
      Add-CargoBinToPath
      Invoke-Cmd { cargo nextest run --workspace --locked --no-fail-fast --status-level fail --final-status-level pass }
    }
  } finally { Pop-Location }
}

function Clear-TargetIfLarge([bool]$Force) {
  $targetDir = Join-Path $Root "target"
  if ($Force) {
    Push-Location $Root
    try { Invoke-Cmd { cargo clean } } finally { Pop-Location }
    Write-Host "cleaned $targetDir"
    return
  }
  if (Test-Path $targetDir) {
    $size = (Get-ChildItem -Recurse -Force -File $targetDir -ErrorAction SilentlyContinue | Measure-Object -Property Length -Sum).Sum
    $gb = [math]::Round($size / 1GB, 1)
    if ($size -gt $TargetWarnBytes) {
      Write-Host "target/ is $gb GB (> 12 GB); running cargo clean..."
      Push-Location $Root
      try { Invoke-Cmd { cargo clean } } finally { Pop-Location }
    } else {
      Write-Host "kept warm target/ ($gb GB, <= 12 GB; pass --all to wipe)"
    }
  } else {
    Write-Host "target/: 0 GB"
  }
}

function Clear-SccacheCache {
  Add-CargoBinToPath
  if (Get-Command sccache -ErrorAction SilentlyContinue) {
    & sccache --stop-server 2>$null | Out-Null
  }
  Start-Sleep -Seconds 1
  $dir = Get-SccacheCacheDir
  if (Test-Path $dir) {
    Remove-Item -Recurse -Force $dir -ErrorAction SilentlyContinue
    Write-Host "cleaned sccache cache ($dir)"
  } else {
    Write-Host "sccache cache already empty ($dir)"
  }
}

function Invoke-Doctor {
  Add-CargoBinToPath
  Write-Host "== ZenPie Doctor =="
  Write-Host "rustc:   $(rustc --version)"
  if ((Get-Command node -ErrorAction SilentlyContinue) -and (Get-Command npm -ErrorAction SilentlyContinue)) {
    Write-Host "node:    $(node --version) / npm $(npm --version)"
  } else {
    Write-Host "WARN:    missing node or npm (required for apps/desktop-ui)"
  }
  if (Test-Path (Join-Path $Root "apps\desktop-ui\node_modules")) {
    Write-Host "ui deps: ok"
  } else {
    Write-Host "WARN:    missing apps/desktop-ui/node_modules (run 'dev.cmd setup' or 'npm ci' in apps/desktop-ui)"
  }
  if (Get-Command cargo-nextest -ErrorAction SilentlyContinue) {
    Write-Host "nextest: $(cargo nextest --version | Select-Object -First 1)"
  } else {
    Write-Host "nextest: MISSING (run 'dev.cmd setup')"
  }
  if (Get-Command sccache -ErrorAction SilentlyContinue) {
    $dir = Get-SccacheCacheDir
    $sz = 0
    if (Test-Path $dir) {
      $sz = (Get-ChildItem -Recurse -Force -File $dir -ErrorAction SilentlyContinue | Measure-Object -Property Length -Sum).Sum
    }
    $mb = [math]::Round($sz / 1MB, 1)
    Write-Host "sccache: $(sccache --version) (cache: $dir, $mb MB)"
  } else {
    Write-Host "sccache: MISSING (run 'dev.cmd setup')"
  }
  $cfg = Get-CargoConfigPath
  if ((Test-Path $cfg) -and ((Get-Content -Raw $cfg) -match 'rustc-wrapper\s*=\s*"sccache"')) {
    Write-Host "cargo wrapper: enabled in $cfg"
  } else {
    Write-Host "cargo wrapper: not set in $cfg (run 'dev.cmd setup' to enable)"
  }
  Clear-TargetIfLarge $false
}

function Invoke-DevSh([string]$Sub, [string[]]$Extra) {
  $bash = Join-Path ${env:ProgramFiles} "Git\bin\bash.exe"
  if (-not (Test-Path $bash)) { $bash = "bash" }
  Push-Location $Root
  try {
    & $bash (Join-Path $Root "scripts\dev.sh") $Sub @Extra
    exit $LASTEXITCODE
  } finally { Pop-Location }
}

Add-CargoBinToPath

switch ($Command.ToLowerInvariant()) {
  "setup" { Ensure-Tools }
  "doctor" { Invoke-Doctor }
  "build-gateway" { Invoke-BuildGateway }
  "build-gui" { Invoke-BuildAll }
  "build" { Invoke-BuildAll }
  "test" { Invoke-Test }
  "check" { Invoke-DevSh "check" $Rest }
  "check-ui" { Invoke-DevSh "check-ui" $Rest }
  "scene" { Invoke-DevSh "scene" $Rest }
  "clean" {
    $force = $Rest -contains "--all"
    $cache = ($Rest -contains "--cache") -or ($Rest -contains "--sccache")
    if (-not $force) { Clear-TargetIfLarge $false } else { Clear-TargetIfLarge $true }
    if ($cache) { Clear-SccacheCache }
  }
  "clean-sccache" { Clear-SccacheCache }
  default {
    Write-Host "ZenPie Windows dev commands (PowerShell):"
    Write-Host "  dev.cmd setup          Install sccache & cargo-nextest and enable sccache globally for this user"
    Write-Host "  dev.cmd doctor         Show toolchain, sccache cache size, target size and config status"
    Write-Host "  dev.cmd build          Build desktop UI + gateway + desktop binaries (debug)"
    Write-Host "  dev.cmd build-gateway  Build headless gateway only (debug)"
    Write-Host "  dev.cmd build-gui      Build UI + desktop & gateway binaries (debug)"
    Write-Host "  dev.cmd test           Run tests with cargo nextest"
    Write-Host "  dev.cmd check          Run full repo check (scripts/dev.sh check)"
    Write-Host "  dev.cmd clean [--all] [--cache]"
    Write-Host "                         Clean target (if >12GB or --all); --cache also wipes sccache cache"
  }
}
