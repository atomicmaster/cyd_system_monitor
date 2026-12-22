# SPDX-License-Identifier: GPL-3.0-only
#
# Runs ./dev with Git for Windows' bash and returns its exit code. All target
# logic stays in ./dev and tools/dev/.

# A bare `bash` can resolve to the WSL launcher in System32, so find Git's own.
$roots = @()
if (Get-Command git -CommandType Application -ErrorAction SilentlyContinue) {
    # <git>\mingw64\libexec\git-core (or ucrt64, clangarm64): walk up to <git>.
    $dir = git --exec-path
    while ($dir) {
        $roots += $dir
        $dir = Split-Path $dir -Parent
    }
}
$roots += "$env:ProgramFiles\Git", "$env:LOCALAPPDATA\Programs\Git"
$bash = $roots |
    Where-Object { (Test-Path "$_\bin\bash.exe") -and (Test-Path "$_\usr\bin") } |
    ForEach-Object { "$_\bin\bash.exe" } |
    Select-Object -First 1

if (-not $bash) {
    [Console]::Error.WriteLine('error: Git Bash not found. Install Git for Windows: winget install Git.Git')
    exit 1
}

& $bash ("$PSScriptRoot\dev" -replace '\\', '/') @args
exit $LASTEXITCODE
