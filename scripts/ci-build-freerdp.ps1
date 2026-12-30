$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$freerdpRoot = Join-Path $repoRoot 'freerdp'
$distDir = Join-Path $freerdpRoot 'dist'
$sslDir = Join-Path $freerdpRoot 'ssl'
$tmpDir = Join-Path $freerdpRoot '_tmp'
$patchFile = Join-Path $repoRoot 'freerdp.patch'
$buildCmd = Join-Path $repoRoot 'build-freerdp.cmd'

$requiredLibs = @(
    (Join-Path $distDir 'lib\freerdp3.lib'),
    (Join-Path $distDir 'lib\freerdp-client3.lib'),
    (Join-Path $distDir 'lib\winpr3.lib')
)

$hasDist = @($requiredLibs | Where-Object { -not (Test-Path $_) }).Count -eq 0
$hasSsl = (Test-Path (Join-Path $sslDir 'bin')) -and ((Get-ChildItem -Path (Join-Path $sslDir 'bin') -Filter '*.dll' -ErrorAction SilentlyContinue | Measure-Object).Count -gt 0)

if ($hasDist -and $hasSsl) {
    Write-Host "FreeRDP dist and OpenSSL/zlib already present; skipping build."
    exit 0
}

New-Item -ItemType Directory -Force -Path $freerdpRoot | Out-Null
New-Item -ItemType Directory -Force -Path $tmpDir | Out-Null

try {
    if (-not $hasSsl) {
        Write-Host "Provisioning x64 MSVC OpenSSL and zlib into $sslDir..."
        if (Test-Path $sslDir) {
            Remove-Item -Recurse -Force $sslDir
        }

        $micromamba = Join-Path $tmpDir 'micromamba.exe'
        $envDir = Join-Path $tmpDir 'conda-env'
        $micromambaUrl = 'https://github.com/mamba-org/micromamba-releases/releases/latest/download/micromamba-win-64'

        Invoke-WebRequest -Uri $micromambaUrl -OutFile $micromamba -UseBasicParsing
        & $micromamba create -y -p $envDir -c conda-forge --platform win-64 openssl zlib libzlib
        if ($LASTEXITCODE -ne 0) {
            throw "micromamba create failed with exit code $LASTEXITCODE"
        }

        $libraryDir = Join-Path $envDir 'Library'
        New-Item -ItemType Directory -Force -Path $sslDir | Out-Null
        foreach ($sub in @('include', 'lib', 'bin')) {
            $srcSub = Join-Path $libraryDir $sub
            if (-not (Test-Path $srcSub)) {
                throw "Expected $srcSub from conda-forge packages, but it was not found."
            }
            Copy-Item -Recurse -Force $srcSub (Join-Path $sslDir $sub)
        }
    }

    if (-not $hasDist) {
        Write-Host "Downloading and building FreeRDP 3.35.0..."
        Get-ChildItem -Path $freerdpRoot -Directory -Filter 'freerdp-*' -ErrorAction SilentlyContinue | Remove-Item -Recurse -Force
        $outDir = Join-Path $freerdpRoot 'out'
        if (Test-Path $outDir) {
            Remove-Item -Recurse -Force $outDir
        }

        $tarball = Join-Path $tmpDir 'freerdp-3.35.0.tar.gz'
        $freerdpUrl = 'https://github.com/FreeRDP/FreeRDP/archive/refs/tags/3.35.0.tar.gz'
        Invoke-WebRequest -Uri $freerdpUrl -OutFile $tarball -UseBasicParsing

        & tar.exe -xzf $tarball -C $freerdpRoot
        if ($LASTEXITCODE -ne 0) {
            throw "tar.exe extraction failed with exit code $LASTEXITCODE"
        }

        $srcDirs = @(Get-ChildItem -Path $freerdpRoot -Directory -Filter 'freerdp-*')
        if ($srcDirs.Count -ne 1) {
            throw "Expected exactly one extracted freerdp-* directory, found $($srcDirs.Count)"
        }
        $srcDir = $srcDirs[0].FullName

        # Initialize an isolated git repo in the extracted source tree so git apply
        # resolves paths against FreeRDP root rather than the outer repository.
        & git -C $srcDir init -q
        if ($LASTEXITCODE -ne 0) {
            throw "git init in $srcDir failed with exit code $LASTEXITCODE"
        }
        & git -C $srcDir apply --whitespace=nowarn $patchFile
        if ($LASTEXITCODE -ne 0) {
            throw "git apply $patchFile failed with exit code $LASTEXITCODE"
        }

        Push-Location $repoRoot
        try {
            & cmd.exe /c "`"$buildCmd`""
            if ($LASTEXITCODE -ne 0) {
                throw "build-freerdp.cmd failed with exit code $LASTEXITCODE"
            }
        }
        finally {
            Pop-Location
        }
    }

    foreach ($lib in $requiredLibs) {
        if (-not (Test-Path $lib)) {
            throw "Missing expected FreeRDP library: $lib"
        }
    }
    $dllCount = (Get-ChildItem -Path (Join-Path $distDir 'bin') -Filter '*.dll' -ErrorAction SilentlyContinue | Measure-Object).Count
    if ($dllCount -eq 0) {
        throw "No DLLs found in $(Join-Path $distDir 'bin')"
    }
    $sslDllCount = (Get-ChildItem -Path (Join-Path $sslDir 'bin') -Filter '*.dll' -ErrorAction SilentlyContinue | Measure-Object).Count
    if ($sslDllCount -eq 0) {
        throw "No DLLs found in $(Join-Path $sslDir 'bin')"
    }

    Write-Host "FreeRDP 3.35.0 and OpenSSL/zlib verified successfully."
}
finally {
    if (Test-Path $tmpDir) {
        Remove-Item -Recurse -Force $tmpDir -ErrorAction SilentlyContinue
    }
    $outDir = Join-Path $freerdpRoot 'out'
    if (Test-Path $outDir) {
        Remove-Item -Recurse -Force $outDir -ErrorAction SilentlyContinue
    }
}
