# Checks that a built Windows app opens a window and stays open.
param([Parameter(Mandatory)][string]$Executable)
$ErrorActionPreference = "Stop"

New-Item -ItemType Directory -Force -Path smoke | Out-Null
$app = Start-Process -FilePath (Resolve-Path $Executable) -PassThru
try {
  $window = $false
  foreach ($attempt in 1..30) {
    Start-Sleep -Seconds 1
    $app.Refresh()
    if ($app.HasExited) { throw "The app closed by itself with code $($app.ExitCode)." }
    if ($app.MainWindowHandle -ne 0) { $window = $true; break }
  }
  if (-not $window) { throw "The app opened no window." }
  Start-Sleep -Seconds 8
  if ($app.HasExited) { throw "The app closed by itself with code $($app.ExitCode)." }

  Add-Type -AssemblyName System.Windows.Forms, System.Drawing
  $screen = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
  $image = New-Object System.Drawing.Bitmap $screen.Width, $screen.Height
  $graphics = [System.Drawing.Graphics]::FromImage($image)
  $graphics.CopyFromScreen($screen.Location, [System.Drawing.Point]::Empty, $screen.Size)
  $image.Save((Join-Path (Resolve-Path smoke) "windows.png"))
} finally {
  if (-not $app.HasExited) { Stop-Process -Id $app.Id -Force }
}
Write-Output "The Windows app opened and stayed open."
