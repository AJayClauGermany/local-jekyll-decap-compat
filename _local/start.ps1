# Used by start.cmd. Works with the PowerShell that comes with Windows 10 and 11.
$ErrorActionPreference = 'Stop'
# The progress display makes downloads many times slower.
$ProgressPreference = 'SilentlyContinue'
[Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12

$repo = if ($env:JEKYLL_LOCAL_RELEASES) { $env:JEKYLL_LOCAL_RELEASES } else { 'https://github.com/AJayClauGermany/local-jekyll-decap-compat/releases' }
$cache = if ($env:JEKYLL_LOCAL_CACHE) { $env:JEKYLL_LOCAL_CACHE } else { Join-Path $env:LOCALAPPDATA 'jekyll-local' }
$apps = Join-Path $cache 'app'
# There is no build for ARM, but Windows runs this one there too.
$file = 'jekyll-local-windows-x64.tar.gz'

function Get-LatestVersion {
    try {
        $request = [Net.HttpWebRequest]::Create("$repo/latest")
        $request.Timeout = 10000
        $request.UserAgent = 'jekyll-local'
        $response = $request.GetResponse()
        $address = $response.ResponseUri.AbsoluteUri
        $response.Close()
        if ($address -match '/tag/([A-Za-z0-9._-]+)$') { return $Matches[1] }
    } catch { }
}

function Install-Version($version) {
    Write-Host "Downloading jekyll-local $version (only when there is a new version)"
    $temporary = Join-Path $apps ".new-$PID"
    New-Item -ItemType Directory -Force (Join-Path $temporary 'app') | Out-Null
    try {
        $archive = Join-Path $temporary $file
        $sums = Join-Path $temporary 'SHA256SUMS'
        Invoke-WebRequest -UseBasicParsing "$repo/download/$version/$file" -OutFile $archive
        Invoke-WebRequest -UseBasicParsing "$repo/download/$version/SHA256SUMS" -OutFile $sums
        $line = Get-Content $sums | Where-Object { $_ -match " \*?$([regex]::Escape($file))$" } | Select-Object -First 1
        if (-not $line -or (Get-FileHash $archive -Algorithm SHA256).Hash -ne ($line -split ' ')[0]) { throw 'The download is damaged.' }
        # Not the tar from Git for Windows, which takes C: for a computer name.
        & "$env:SystemRoot\System32\tar.exe" -xzf $archive -C (Join-Path $temporary 'app')
        if ($LASTEXITCODE -ne 0) { throw 'The download could not be unpacked.' }
        $target = Join-Path $apps $version
        if (Test-Path $target) { Remove-Item -Recurse -Force $target }
        Move-Item (Join-Path $temporary 'app') $target
        # Versions from long ago only take up space.
        Get-ChildItem $apps -Directory | Where-Object { $_.Name -ne $version -and $_.LastWriteTime -lt (Get-Date).AddDays(-60) } | Remove-Item -Recurse -Force -ErrorAction SilentlyContinue
    } finally {
        Remove-Item -Recurse -Force $temporary -ErrorAction SilentlyContinue
    }
}

Set-Location (Join-Path $PSScriptRoot '..')
$program = $null
if ($env:JEKYLL_LOCAL_HOME) {
    $program = Join-Path $env:JEKYLL_LOCAL_HOME 'jekyll-local.exe'
} else {
    New-Item -ItemType Directory -Force $apps | Out-Null
    $version = if ($env:JEKYLL_LOCAL_VERSION) { $env:JEKYLL_LOCAL_VERSION } else { Get-LatestVersion }
    if ($version) {
        $program = Join-Path $apps "$version\jekyll-local.exe"
        if (-not (Test-Path $program)) {
            try { Install-Version $version } catch { Write-Host "The new version could not be downloaded. $_" }
        }
    }
    if (-not $program -or -not (Test-Path $program)) {
        # Offline: go on with the newest one that is here.
        $newest = Get-ChildItem $apps -Directory | Where-Object { Test-Path (Join-Path $_.FullName 'jekyll-local.exe') } | Sort-Object LastWriteTime -Descending | Select-Object -First 1
        $program = if ($newest) { Join-Path $newest.FullName 'jekyll-local.exe' } else { (Get-Command jekyll-local.exe -ErrorAction SilentlyContinue).Source }
    }
}
if (-not $program -or -not (Test-Path $program)) {
    Write-Host 'jekyll-local could not be downloaded. Check the internet connection and try again.'
    exit 1
}
& $program @args
exit $LASTEXITCODE
