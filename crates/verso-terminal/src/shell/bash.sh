# Bash reads this instead of the reader's own file, which comes first here.
if [ -r ~/.bashrc ]; then
    . ~/.bashrc
fi
__verso_history=@HISTORY@
__verso_mark() {
    local text=$2
    text=${text//\\/\\\\}
    text=${text//$'\n'/\\n}
    text=${text//$'\r'/\\r}
    text=${text//$'\e'/\\e}
    text=${text//$'\a'/\\a}
    builtin printf '\e]7707;@KEY@;%s;%s\a' "$1" "$text"
}
__verso_prompt() {
    local status=$?
    # Not earlier, as Bash reads the reader's own history after this file.
    if [ -n "${__verso_history-}" ]; then
        builtin history -r "$__verso_history"
        unset __verso_history
    fi
    __verso_mark prompt "$PWD"
    return $status
}
__verso_run() {
    local line
    line=$(HISTTIMEFORMAT='' builtin history 1)
    # Without the number and the sign of a changed entry.
    if [[ $line =~ ^\ *[0-9]+.\ (.*)$ ]]; then
        __verso_mark run "${BASH_REMATCH[1]}"
    fi
}
case $(declare -p PROMPT_COMMAND 2>/dev/null) in
"declare -a"*) PROMPT_COMMAND+=(__verso_prompt) ;;
*) PROMPT_COMMAND=${PROMPT_COMMAND:+$PROMPT_COMMAND$'\n'}__verso_prompt ;;
esac
PS0=${PS0-}'$(__verso_run)'
