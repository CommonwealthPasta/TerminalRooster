# Asks for an API key, without showing it, then starts Claude Code with it:
# for PowerShell what api-key.sh is for bash and zsh (see there). Read and run
# as a script block, as scripts may not be allowed to run from files.

param([string] $launch, [string] $file)

$key = $null
$before = $env:ANTHROPIC_API_KEY
$say = { param($stage) [Console]::Write("$([char]27)]1337;SetUserVar=terminalrooster_key=$stage$([char]7)") }
try {
    if (-not (Get-Command claude -ErrorAction Ignore)) {
        '@MISSING@'
        return
    }
    & $say YXNr
    # Read-Host adds the colon and the space.
    $key = [Net.NetworkCredential]::new('', (Read-Host '@PROMPT@' -AsSecureString)).Password.Trim()
    if (-not $key) { return }
    & $say cnVu
    $task = $null
    if ($file) {
        # The space: see `KeyShell::ask`.
        $task = ' ' + [IO.File]::ReadAllText($file)
        # Up to 7.2, PowerShell passes programs a `"` as it is, for them to take
        # as the end of the argument, and Windows PowerShell so a `\` at the
        # end, with the quote it puts there.
        $passing = Get-Variable PSNativeCommandArgumentPassing -ValueOnly -ErrorAction Ignore
        if ($passing -notin 'Windows', 'Standard') {
            $task = $task -replace '(\\*)"', '$1$1\"' -replace '\\$', '\ '
        }
        $launch += ' $task'
    }
    # The shell is Claude Code's until it ends; after that, the key is gone.
    $env:ANTHROPIC_API_KEY = $key
    & ([scriptblock]::Create($launch))
} finally {
    if ($key) { $env:ANTHROPIC_API_KEY = $before }
    & $say ZW5k
}
