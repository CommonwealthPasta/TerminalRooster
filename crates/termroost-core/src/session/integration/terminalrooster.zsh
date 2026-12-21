# TerminalRooster shell integration for zsh.
#
# When a command typed at the prompt starts, tells the terminal what runs:
# OSC 633;E with the command, then OSC 133;C. After it, tells how it ended:
# OSC 633;E with the command line, then OSC 133;D with the exit status.
# At every prompt, reports the working directory with OSC 633;P;Cwd=<dir>.
# Keeps the terminal's own history in the file TERMINALROOSTER_HISTFILE names.
# The .zshenv zsh is started with sources this file (see terminalrooster.zshenv);
# the hooks go in at the first prompt, after ~/.zshrc, which may set the hook
# lists afresh (prompt themes do).
#
# Each function starts with `emulate -L zsh`: the user's options (KSH_ARRAYS,
# SH_WORD_SPLIT and others) don't apply in them.

if [[ -z "${__terminalrooster_loaded-}" ]]; then
    __terminalrooster_loaded=1
    # Not for programs started from this shell.
    __terminalrooster_histfile="${TERMINALROOSTER_HISTFILE-}"
    builtin unset TERMINALROOSTER_HISTFILE

    __terminalrooster_history=
    __terminalrooster_running=
    __terminalrooster_command=
    __terminalrooster_escaped=
    __terminalrooster_pwd=
    __terminalrooster_cwd=

    # Escapes $1 for an OSC 633 parameter into __terminalrooster_escaped (not
    # printed: capturing output takes a subshell).
    __terminalrooster_escape() {
        builtin emulate -L zsh
        local s="$1"
        s="${s//\\/\\\\}"
        s="${s//;/\\x3b}"
        s="${s//$'\n'/\\x0a}"
        s="${s//$'\r'/\\x0d}"
        s="${s//$'\a'/}"
        s="${s//$'\e'/}"
        __terminalrooster_escaped="$s"
    }

    __terminalrooster_preexec() {
        builtin emulate -L zsh
        __terminalrooster_running=1
        # The line as typed; with history off zsh gives only a short form.
        __terminalrooster_command="${1:-$2}"
        __terminalrooster_escape "$__terminalrooster_command"
        builtin printf '\e]633;E;%s\a\e]133;C\a' "$__terminalrooster_escaped"
    }

    __terminalrooster_precmd() {
        local ret=$?
        builtin emulate -L zsh
        # Adds the command just typed to the terminal's history file.
        [[ -n "$__terminalrooster_history" ]] && builtin fc -AI
        if [[ -n "$__terminalrooster_running" ]]; then
            __terminalrooster_running=
            local line=
            (( ret != 0 )) && line="$__terminalrooster_command"
            __terminalrooster_escape "$line"
            builtin printf '\e]633;E;%s\a\e]133;D;%s\a' "$__terminalrooster_escaped" "$ret"
        fi
        # Where the shell is, so the terminal starts there after a restart.
        # Said at every prompt: what ran may have said otherwise (the shell of
        # another computer, over ssh).
        if [[ "$PWD" != "$__terminalrooster_pwd" ]]; then
            __terminalrooster_pwd="$PWD"
            __terminalrooster_escape "$PWD"
            __terminalrooster_cwd="$__terminalrooster_escaped"
        fi
        builtin printf '\e]633;P;Cwd=%s\a' "$__terminalrooster_cwd"
        return ret
    }

    # Runs once, at the first prompt: ~/.zshrc has run, and zsh has read the
    # user's history.
    __terminalrooster_start() {
        builtin emulate -L zsh
        precmd_functions=(${precmd_functions:#__terminalrooster_start})

        # The terminal's own history, so that after a restart Up brings back
        # what was typed here. A new terminal's file starts as a copy of the
        # history zsh read at startup; an existing one is read instead of it.
        # Each command is added as soon as it ran (see the prompt hook), so a
        # shell that is ended loses none. Only where zsh keeps history at all.
        if [[ -n "$__terminalrooster_histfile" && -n "${HISTFILE-}" ]] && (( ${SAVEHIST:-0} > 0 )); then
            if [[ -f "$__terminalrooster_histfile" ]] || builtin fc -W "$__terminalrooster_histfile" 2>/dev/null; then
                builtin fc -p "$__terminalrooster_histfile"
                __terminalrooster_history=1
            fi
        fi

        # First, to see how the command ended before other hooks change $?.
        precmd_functions=(__terminalrooster_precmd $precmd_functions)
        preexec_functions+=(__terminalrooster_preexec)
        __terminalrooster_precmd
    }
    precmd_functions+=(__terminalrooster_start)
fi
