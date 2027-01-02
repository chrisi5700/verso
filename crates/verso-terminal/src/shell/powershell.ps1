# Runs after the reader's own profile.
$global:__VersoPrompt = $function:prompt
$global:__VersoRead = $function:PSConsoleHostReadLine
$global:__VersoCommands = @(
@HISTORY@
)
function global:__Verso-Mark([string]$what, [string]$text) {
    $text = $text.Replace('\', '\\').Replace("`n", '\n').Replace("`r", '\r')
    $text = $text.Replace([string][char]27, '\e').Replace([string][char]7, '\a')
    "$([char]27)]7707;@KEY@;$what;$text$([char]7)"
}
function global:prompt {
    $text = & $global:__VersoPrompt
    $folder = (Get-Location -PSProvider FileSystem).ProviderPath
    "$(__Verso-Mark 'prompt' $folder)$text"
}
if ($global:__VersoRead) {
    function global:PSConsoleHostReadLine {
        if ($global:__VersoCommands) {
            $commands = $global:__VersoCommands
            $global:__VersoCommands = $null
            # They are in the reader's own file already.
            $style = (Get-PSReadLineOption).HistorySaveStyle
            Set-PSReadLineOption -HistorySaveStyle SaveNothing
            foreach ($command in $commands) {
                [Microsoft.PowerShell.PSConsoleReadLine]::AddToHistory($command)
            }
            Set-PSReadLineOption -HistorySaveStyle $style
        }
        $line = & $global:__VersoRead
        $Host.UI.Write((__Verso-Mark 'run' $line))
        $line
    }
}
