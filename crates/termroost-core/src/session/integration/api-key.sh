# Asks for an API key, without showing it, then starts Claude Code with it.
#
# TerminalRooster types a line that sources this into bash or zsh (see
# `agent::key`), with the command that starts Claude Code and, if there is
# one, the file with the first thing to say to it. Only Claude Code gets the
# key: the shell doesn't have it, so another Claude Code started here later
# uses the login.
#
# Tells the terminal how far it is with OSC 1337;SetUserVar=terminalrooster_key,
# in base64: ask (YXNr) as it asks, run (cnVu) with a key, end (ZW5k).

__terminalrooster_api_key() {
    # (Not `status`, which zsh keeps for itself.)
    local key= task= code=0
    # Aliases and functions count too.
    if command -v claude >/dev/null 2>&1; then
        printf '@PROMPT@\033]1337;SetUserVar=terminalrooster_key=YXNr\007'
        read -rs key
        echo
        if [ -n "$key" ]; then
            printf '\033]1337;SetUserVar=terminalrooster_key=cnVu\007'
            # The space: see `KeyShell::ask`.
            [ -n "$2" ] && task=" $(cat "$2")"
            # `eval`, for an alias to count.
            if [ -n "$task" ]; then
                eval "ANTHROPIC_API_KEY=\$key $1 \"\$task\""
            else
                eval "ANTHROPIC_API_KEY=\$key $1"
            fi
            code=$?
        fi
    else
        echo '@MISSING@'
        code=127
    fi
    printf '\033]1337;SetUserVar=terminalrooster_key=ZW5k\007'
    return $code
}
__terminalrooster_api_key "$@"
