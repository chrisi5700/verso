# Zsh reads this instead of the reader's own file, which comes first here. The
# files after it are read from where they always are.
if [[ -n ${VERSO_ZDOTDIR+x} ]]; then
    export ZDOTDIR=$VERSO_ZDOTDIR
    unset VERSO_ZDOTDIR
else
    unset ZDOTDIR
fi
if [[ -r ${ZDOTDIR:-$HOME}/.zshenv ]]; then
    builtin source "${ZDOTDIR:-$HOME}/.zshenv"
fi
if [[ -o interactive ]]; then
    _verso_mark() {
        builtin emulate -L zsh
        builtin local text=$2
        text=${text//\\/\\\\}
        text=${text//$'\n'/\\n}
        text=${text//$'\r'/\\r}
        text=${text//$'\e'/\\e}
        text=${text//$'\a'/\\a}
        builtin print -rn -- $'\e]7707;@KEY@;'"$1;$text"$'\a'
    }
    _verso_prompt() { _verso_mark prompt "$PWD" }
    _verso_run() { _verso_mark run "${1:-$3}" }
    # At the first prompt, as the reader's files may set up the history.
    _verso_start() {
        builtin local offers=@OFFERS@
        precmd_functions=(${precmd_functions:#_verso_start} _verso_prompt)
        preexec_functions+=(_verso_run)
        builtin fc -R @HISTORY@
        if [[ -n $offers ]]; then
            builtin print -rz -- "$offers"
        fi
        _verso_prompt
        builtin unfunction _verso_start
    }
    builtin typeset -ga precmd_functions preexec_functions
    precmd_functions+=(_verso_start)
fi
