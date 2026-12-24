param([switch]$Install)
$ErrorActionPreference = 'Continue'
$projectRoot = $PSScriptRoot
Push-Location $projectRoot
try {
    & cargo build --workspace --release
    if ($LASTEXITCODE -ne 0) { throw 'Falha na compilacao.' }

    $browserFound = $false
    foreach ($envVar in @($env:YTKB_BROWSER_PATH, $env:YTKB_BRAVE_PATH)) {
        if ($envVar -and (Test-Path -LiteralPath $envVar)) { $browserFound = $true }
    }
    $relBrowsers = @(
        'BraveSoftware\Brave-Browser\Application\brave.exe',
        'Google\Chrome\Application\chrome.exe',
        'Microsoft\Edge\Application\msedge.exe',
        'Chromium\Application\chrome.exe'
    )
    foreach ($root in @($env:LOCALAPPDATA, $env:ProgramFiles, ${env:ProgramFiles(x86)})) {
        if (-not $root) { continue }
        foreach ($rel in $relBrowsers) {
            if (Test-Path (Join-Path $root $rel)) { $browserFound = $true }
        }
    }
    if (-not $browserFound) {
        Write-Warning 'Nenhum navegador Chromium encontrado (Brave, Chrome, Edge ou Chromium). O backend --backend brave e frame --sharp ficarao indisponiveis.'
    }

    if ($Install) {
        $ErrorActionPreference = 'Stop'
        $installDir = Join-Path $env:LOCALAPPDATA 'Programs\ytkb'
        New-Item -ItemType Directory -Force -Path $installDir | Out-Null

        $ytkbSrc = Join-Path $projectRoot 'target\release\ytkb.exe'
        $pickerSrc = Join-Path $projectRoot 'target\release\ytpicker.exe'
        Copy-Item -LiteralPath $ytkbSrc -Destination $installDir -Force
        Copy-Item -LiteralPath $pickerSrc -Destination $installDir -Force
        if (-not (Test-Path (Join-Path $installDir 'ytkb.exe'))) { throw 'ytkb.exe nao foi copiado.' }
        if (-not (Test-Path (Join-Path $installDir 'ytpicker.exe'))) { throw 'ytpicker.exe nao foi copiado.' }

        $existingPath = [Environment]::GetEnvironmentVariable('Path', 'User')
        if ($null -eq $existingPath) { $existingPath = '' }
        if (($existingPath -split ';') -notcontains $installDir) {
            [Environment]::SetEnvironmentVariable('Path', (($existingPath.TrimEnd(';') + ';' + $installDir).TrimStart(';')), 'User')
        }

        $protocolRoot = 'HKCU:\Software\Classes\ytpicker'
        New-Item -Path $protocolRoot -Force | Out-Null
        Set-ItemProperty -Path $protocolRoot -Name '(Default)' -Value 'URL:YTPicker Protocol'
        Set-ItemProperty -Path $protocolRoot -Name 'URL Protocol' -Value ''
        New-Item -Path "$protocolRoot\DefaultIcon" -Force | Out-Null
        Set-ItemProperty -Path "$protocolRoot\DefaultIcon" -Name '(Default)' -Value ((Join-Path $installDir 'ytpicker.exe') + ',0')
        New-Item -Path "$protocolRoot\shell\open\command" -Force | Out-Null
        Set-ItemProperty -Path "$protocolRoot\shell\open\command" -Name '(Default)' -Value ('"' + (Join-Path $installDir 'ytpicker.exe') + '" "%1"')

        $skillSrc = Join-Path $projectRoot 'skills\ytkb\SKILL.md'
        foreach ($skillDir in @(
            (Join-Path $env:USERPROFILE '.agents\skills\ytkb'),
            (Join-Path $env:USERPROFILE '.claude\skills\ytkb')
        )) {
            New-Item -ItemType Directory -Force -Path $skillDir | Out-Null
            Copy-Item -LiteralPath $skillSrc -Destination $skillDir -Force
        }

        Write-Host 'Instalacao concluida. Abra um novo terminal para usar ytkb e ytkb mcp.'
    }
} finally { Pop-Location }
