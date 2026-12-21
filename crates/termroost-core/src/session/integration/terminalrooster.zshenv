# TerminalRooster shell integration for zsh: the .zshenv zsh reads first.
#
# TerminalRooster starts zsh with ZDOTDIR set to the folder this file is in,
# and the user's own ZDOTDIR (if they have one) in TERMINALROOSTER_ZSH_ZDOTDIR.
# This puts the user's back, so zsh reads their .zprofile, .zshrc and .zlogin
# as it always does, runs their .zshenv, and in an interactive shell sources
# terminalrooster.zsh from the folder above. Programs started from the shell,
# other zsh among them, get the user's ZDOTDIR.
#
# Everything is `builtin`: the user's .zshenv may have aliases.

__terminalrooster_dir="${ZDOTDIR:h}"
if [[ -n "${TERMINALROOSTER_ZSH_ZDOTDIR+set}" ]]; then
    builtin export ZDOTDIR="$TERMINALROOSTER_ZSH_ZDOTDIR"
    builtin unset TERMINALROOSTER_ZSH_ZDOTDIR
else
    builtin unset ZDOTDIR
fi

# The user's own, read as zsh would have: with no ZDOTDIR, from HOME.
if [[ -r "${ZDOTDIR-$HOME}/.zshenv" ]]; then
    builtin source "${ZDOTDIR-$HOME}/.zshenv"
fi

if [[ -o interactive && -r "$__terminalrooster_dir/terminalrooster.zsh" ]]; then
    builtin source "$__terminalrooster_dir/terminalrooster.zsh"
else
    # Not for programs started from this shell.
    builtin unset TERMINALROOSTER_HISTFILE
fi
builtin unset __terminalrooster_dir
