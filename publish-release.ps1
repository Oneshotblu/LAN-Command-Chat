<#
Publishes the version in VERSION as a GitHub release of Oneshotblu/LAN-Command-Chat using gh.

Checks the version format, the files in dist\ and release-notes\<version>.md, then creates the
release with the assets attached. Never overwrites: if the release already exists it stops,
unless -Replace is given (then the assets are re-uploaded with --clobber).

Usage:
    .\publish-release.ps1            # create release v<version> with the dist assets
    .\publish-release.ps1 -DryRun    # check everything, print the gh command and file sizes, do nothing
    .\publish-release.ps1 -Replace   # release exists: re-upload the assets with --clobber
#>
[CmdletBinding()]
param(
    [switch]$DryRun,
    [switch]$Replace
)

$ErrorActionPreference = 'Stop'

$repo        = 'Oneshotblu/LAN-Command-Chat'
$base        = if ($PSScriptRoot) { $PSScriptRoot } else { (Get-Location).Path }
$versionPath = Join-Path $base 'VERSION'
$notesRel    = "release-notes\{0}.md"

function Fail($message) {
    Write-Host $message -ForegroundColor Red
    exit 1
}

# 1. version
if (-not (Test-Path -LiteralPath $versionPath)) {
    Fail "VERSION file not found: $versionPath"
}
$v = (Get-Content -LiteralPath $versionPath -Raw).Trim()
if ($v -notmatch '^\d+\.\d+\.\d+$') {
    Fail "VERSION contains '$v', expected something like 1.1.0 (digits.digits.digits)."
}

# 2. assets
$required = @(
    "dist\LAN-Command-Chat-Setup-$v.exe",
    "dist\LAN-Command-Chat-$v.exe",
    "dist\LAN-Command-Chat-$v-win64.zip"
)
$optional = @(
    "dist\LAN-Command-Chat-$v.apk"
)

$assets  = @()
$missing = @()
foreach ($rel in $required) {
    $full = Join-Path $base $rel
    if (Test-Path -LiteralPath $full) { $assets += $full } else { $missing += $rel }
}
foreach ($rel in $optional) {
    $full = Join-Path $base $rel
    if (Test-Path -LiteralPath $full) { $assets += $full }
}
if ($missing.Count -gt 0) {
    Fail ("Missing release file(s):`n  " + ($missing -join "`n  ") + "`nRun .\build-release.ps1 first.")
}

# 3. notes
$notesRelExpanded = $notesRel -f $v
$notesPath = Join-Path $base $notesRelExpanded
if (-not (Test-Path -LiteralPath $notesPath)) {
    Fail "Release notes not found: $notesRelExpanded`nWrite them before publishing."
}

$tag = "v$v"
$title = "LAN Command Chat $v"

function Quoted($p) {
    if ($p -match '\s') { return '"' + $p + '"' }
    return $p
}

$createCmd = 'gh release create ' + (Quoted $tag) + ' ' + (($assets | ForEach-Object { Quoted $_ }) -join ' ') +
             ' -R ' + $repo + ' --title "' + $title + '" --notes-file ' + (Quoted $notesRelExpanded) + ' --latest'
$uploadCmd = 'gh release upload ' + (Quoted $tag) + ' ' + (($assets | ForEach-Object { Quoted $_ }) -join ' ') +
             ' -R ' + $repo + ' --clobber'

# 8. dry run: stop before touching gh
if ($DryRun) {
    Write-Host "Dry run: version $v, $($assets.Count) file(s)."
    foreach ($file in $assets) {
        $size = (Get-Item -LiteralPath $file).Length
        Write-Host ("  {0,12:N0} bytes  {1}" -f $size, (Split-Path $file -Leaf))
    }
    Write-Host ''
    Write-Host 'Command that would run:'
    if ($Replace) { Write-Host $uploadCmd } else { Write-Host $createCmd }
    exit 0
}

# 4. gh installed? otherwise publish through the GitHub REST API
if (-not (Get-Command gh -ErrorAction SilentlyContinue)) {
    [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12

    # token from the git credential store; kept in a variable, never printed
    $token = $null
    try {
        $psi = New-Object System.Diagnostics.ProcessStartInfo
        $psi.FileName = 'git'
        $psi.Arguments = 'credential fill'
        $psi.UseShellExecute = $false
        $psi.RedirectStandardInput = $true
        $psi.RedirectStandardOutput = $true
        $psi.RedirectStandardError = $true
        $psi.CreateNoWindow = $true
        $psi.EnvironmentVariables['GCM_INTERACTIVE'] = 'never'
        $proc = [System.Diagnostics.Process]::Start($psi)
        $proc.StandardInput.Write("protocol=https`nhost=github.com`n`n")
        $proc.StandardInput.Close()
        $credOut = $proc.StandardOutput.ReadToEnd()
        $proc.WaitForExit()
        foreach ($line in ($credOut -split "`n")) {
            if ($line -match '^password=(.+)$') { $token = $Matches[1].Trim() }
        }
    } catch {
        Fail "Could not read the GitHub token from 'git credential fill': $($_.Exception.Message)"
    }
    if (-not $token) {
        Fail "No GitHub token found in the git credential store for github.com.`nRun 'git credential approve' once or configure a personal access token."
    }

    $headers = @{
        Authorization = "Bearer $token"
        Accept        = 'application/vnd.github+json'
        'User-Agent'  = 'lan-command-chat-publisher'
    }

    # 6. release already there?
    $release = $null
    try {
        $release = Invoke-RestMethod -Method Get -Uri "https://api.github.com/repos/$repo/releases/tags/$tag" -Headers $headers -UseBasicParsing
    } catch {
        $status = 0
        if ($_.Exception.Response) { $status = [int]$_.Exception.Response.StatusCode }
        if ($status -ne 404) {
            Fail "GitHub API check for $tag failed (HTTP $status): $($_.Exception.Message)"
        }
    }

    if ($release) {
        if (-not $Replace) {
            Fail "Release $tag already exists on $repo. Nothing changed (use -Replace to re-upload the assets)."
        }
        $assetsApi = "https://api.github.com/repos/$repo/releases/$($release.id)/assets"
        Write-Host "Release $tag exists, re-uploading assets..."
        $existing = @(Invoke-RestMethod -Method Get -Uri $assetsApi -Headers $headers -UseBasicParsing)
        foreach ($file in $assets) {
            $name = Split-Path $file -Leaf
            foreach ($old in $existing) {
                if ($old.name -eq $name) {
                    Invoke-RestMethod -Method Delete -Uri "$assetsApi/$($old.id)" -Headers $headers -UseBasicParsing | Out-Null
                }
            }
        }
    } else {
        # 7. create
        Write-Host "Creating release $tag on $repo..."
        $payload = ConvertTo-Json -Compress @{
            tag_name         = $tag
            target_commitish = 'main'
            name             = $title
            body             = (Get-Content -LiteralPath $notesPath -Raw -Encoding UTF8)
            make_latest      = 'true'
        }
        $release = Invoke-RestMethod -Method Post -Uri "https://api.github.com/repos/$repo/releases" `
            -Headers $headers -ContentType 'application/json; charset=utf-8' `
            -Body ([System.Text.Encoding]::UTF8.GetBytes($payload)) -UseBasicParsing
    }

    foreach ($file in $assets) {
        $name = [uri]::EscapeDataString((Split-Path $file -Leaf))
        $uploadUri = "https://uploads.github.com/repos/$repo/releases/$($release.id)/assets?name=$name"
        Invoke-RestMethod -Method Post -Uri $uploadUri -Headers $headers `
            -ContentType 'application/octet-stream' -InFile $file -UseBasicParsing | Out-Null
        Write-Host "  uploaded $(Split-Path $file -Leaf)"
    }

    Write-Host "Done: https://github.com/$repo/releases/tag/$tag"
    exit 0
}

# 5. logged in?
$null = gh auth status 2>&1
if ($LASTEXITCODE -ne 0) {
    Fail "gh is not logged in to GitHub. Run: gh auth login"
}

# 6. release already there?
$null = gh release view $tag -R $repo 2>&1
$exists = ($LASTEXITCODE -eq 0)

if ($exists) {
    if (-not $Replace) {
        Fail "Release $tag already exists on $repo. Nothing changed (use -Replace to re-upload the assets)."
    }
    Write-Host "Release $tag exists, re-uploading assets (--clobber)..."
    & gh release upload $tag @assets -R $repo --clobber
    if ($LASTEXITCODE -ne 0) { Fail "gh release upload failed (exit $LASTEXITCODE)." }
    Write-Host "Done: https://github.com/$repo/releases/tag/$tag"
    exit 0
}

# 7. create
Write-Host "Creating release $tag on $repo..."
& gh release create $tag @assets -R $repo --title $title --notes-file $notesRelExpanded --latest
if ($LASTEXITCODE -ne 0) { Fail "gh release create failed (exit $LASTEXITCODE)." }
Write-Host "Done: https://github.com/$repo/releases/tag/$tag"
exit 0
