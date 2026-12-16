$ErrorActionPreference = 'Stop'
$installer = Get-ChildItem -Path "$PSScriptRoot/../../target/distribution/*/windows-x64/LumenWebView-Setup.exe" |
    Sort-Object LastWriteTime -Descending | Select-Object -First 1
if (!$installer) { throw "Installer not found" }
if (Test-Path "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\TonhoStudios.LumenWebView_is1") {
    throw "Existing runtime detected. Use a clean test account."
}
$root = Join-Path ([IO.Path]::GetTempPath()) ("lumen-install-" + [guid]::NewGuid())
$uninstaller = Join-Path $root "unins000.exe"
try {
    $setup = Start-Process -WindowStyle Hidden -FilePath $installer.FullName -ArgumentList "/VERYSILENT /NORESTART /SUPPRESSMSGBOXES /DIR=`"$root`"" -PassThru -Wait
    if ($setup.ExitCode -ne 0) { throw "Installation failed" }
    $exe = Join-Path $root "LumenWebView.exe"
    & $exe --version
    if ($LASTEXITCODE -ne 0) { throw "Version check failed" }
    & $exe --smoke-test
    if ($LASTEXITCODE -ne 0) { throw "Window test failed" }
    Add-Type -AssemblyName System.Windows.Forms
    $form = New-Object System.Windows.Forms.Form
    try {
        $handle = $form.Handle.ToInt64()
        $child = Start-Process -FilePath $exe -WindowStyle Hidden -ArgumentList "--parent $handle --width 160 --height 100 --smoke-test" -PassThru
        $deadline = [DateTime]::UtcNow.AddSeconds(20)
        while (!$child.HasExited -and [DateTime]::UtcNow -lt $deadline) {
            [System.Windows.Forms.Application]::DoEvents()
            Start-Sleep -Milliseconds 20
        }
        if (!$child.HasExited -or $child.ExitCode -ne 0 -or $form.IsDisposed) { throw "Embedded window test failed" }
    } finally { $form.Dispose() }
} finally {
    if (Test-Path -LiteralPath $uninstaller) {
        $uninstall = Start-Process -FilePath $uninstaller -WindowStyle Hidden -ArgumentList "/VERYSILENT /NORESTART /SUPPRESSMSGBOXES" -PassThru -Wait
        if ($uninstall.ExitCode -ne 0 -or (Test-Path -LiteralPath (Join-Path $root "LumenWebView.exe"))) { throw "Uninstall failed" }
    }
}
Write-Output "Installation, standalone, HWND and uninstallation passed"
