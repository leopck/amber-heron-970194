# Runs the installed app's scroll benchmark once, samples the whole process's memory from outside while it runs,
# optionally takes a screenshot of the running app, and appends the figures to the CI job summary.
#   bench-scroll.ps1 -Exe <agenthub.exe> -Label <name> -Out <folder> [-Screenshot] [-- extra app arguments]
param(
  [Parameter(Mandatory)] [string]$Exe,
  [Parameter(Mandatory)] [string]$Label,
  [Parameter(Mandatory)] [string]$Out,
  [switch]$Screenshot,
  [string[]]$Extra = @()
)
$ErrorActionPreference = 'Stop'
$limit = [TimeSpan]::FromMinutes(15)
$screenshotAfter = [TimeSpan]::FromSeconds(8)

$stdout = Join-Path $Out "bench-scroll-$Label.txt"
$stderr = Join-Path $Out "bench-scroll-$Label-errors.txt"
$app = Start-Process -FilePath $Exe -ArgumentList (@('--bench-scroll') + $Extra) -PassThru -NoNewWindow `
  -RedirectStandardOutput $stdout -RedirectStandardError $stderr
$null = $app.Handle # keeps the handle open, so ExitCode can be read after the process ended

# Private bytes: committed memory only this process uses. Working set: what it has in RAM now. Highest values seen.
$privateMax = 0; $workingSetMax = 0
$started = Get-Date; $shot = -not $Screenshot
while (-not $app.HasExited -and ((Get-Date) - $started) -lt $limit) {
  $app.Refresh()
  $privateMax = [Math]::Max($privateMax, $app.PrivateMemorySize64)
  $workingSetMax = [Math]::Max($workingSetMax, $app.WorkingSet64)
  if (-not $shot -and ((Get-Date) - $started) -ge $screenshotAfter) {
    Add-Type -AssemblyName System.Windows.Forms, System.Drawing
    $screen = [System.Windows.Forms.SystemInformation]::VirtualScreen
    $bitmap = New-Object System.Drawing.Bitmap $screen.Width, $screen.Height
    [System.Drawing.Graphics]::FromImage($bitmap).CopyFromScreen($screen.Left, $screen.Top, 0, 0, $bitmap.Size)
    $bitmap.Save((Join-Path $Out "app-running-$Label.png"))
    $shot = $true
  }
  Start-Sleep -Milliseconds 250
}
if (-not $app.HasExited) { $app.Kill(); throw "agenthub --bench-scroll ($Label) did not finish in $limit" }

"### Scroll benchmark, $Label (1920x1080, WARP: no GPU, a pessimistic bound)" >> $env:GITHUB_STEP_SUMMARY
"Whole process, highest seen: private bytes $([Math]::Round($privateMax / 1MB)) MiB, working set $([Math]::Round($workingSetMax / 1MB)) MiB" >> $env:GITHUB_STEP_SUMMARY
'```' >> $env:GITHUB_STEP_SUMMARY
Get-Content $stdout >> $env:GITHUB_STEP_SUMMARY
'```' >> $env:GITHUB_STEP_SUMMARY
Get-Content $stdout
Get-Content $stderr
if ($app.ExitCode) { throw "agenthub --bench-scroll ($Label) exited with $($app.ExitCode)" }
