# 桌面端窗口冒烟（Windows）：逐页拉起真实窗口、全屏截图、校验干净退出。
# 用法：desktop-smoke.ps1 -Bin <zenpie.exe> -Out <截图输出目录>
param([string]$Bin, [string]$Out)
$ErrorActionPreference = "Stop"
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
New-Item -ItemType Directory -Force -Path $Out | Out-Null
$status = 0
$specs = @(@("overview"), @("capability:mcp-hub"), @("agents", "--drawer"), @("settings"))
foreach ($spec in $specs) {
  $page = $spec[0]
  $name = "windows-" + ($page -replace ":", "-")
  $extra = @()
  if ($spec.Length -gt 1) { $extra = $spec[1..($spec.Length - 1)] }
  $argv = @("--gui", "--demo", "--page", $page) + $extra + @("--size", "1240x800", "--exit-after-ms", "12000")
  $p = Start-Process -FilePath $Bin -ArgumentList $argv -PassThru -RedirectStandardError "$Out\$name.log"
  Start-Sleep -Seconds 8
  if ($p.HasExited) { Write-Host "::error::$page 窗口提前退出"; Get-Content "$Out\$name.log"; $status = 1; continue }
  $b = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
  $bmp = New-Object System.Drawing.Bitmap $b.Width, $b.Height
  $g = [System.Drawing.Graphics]::FromImage($bmp)
  $g.CopyFromScreen($b.Location, [System.Drawing.Point]::Empty, $b.Size)
  $bmp.Save("$Out\$name.png")
  $p.WaitForExit()
  if ($p.ExitCode -eq 0) { Write-Host "${page}：截图完成，进程干净退出" }
  else { Write-Host "::error::$page 退出码 $($p.ExitCode)"; Get-Content "$Out\$name.log"; $status = 1 }
}
exit $status
