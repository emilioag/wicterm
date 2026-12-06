# wicterm shell integration for zsh: OSC 133 semantic prompt marks.
#   133;A  prompt start      133;C;cmdline=CMD  command started
#   133;D;EXIT  command finished
#   133;X;c=CURSOR;l=LEN  line editor state (wicterm: click to move, edit selections)
[[ -n "${_WICTERM_INTEGRATED-}" ]] && return
typeset -g _WICTERM_INTEGRATED=1
typeset -gi _wicterm_running=0
typeset -gi _wicterm_zle_hooked=0

_wicterm_precmd() {
  local ret=$?
  if (( _wicterm_running )); then
    builtin printf '\e]133;D;%s\a' "$ret"
    _wicterm_running=0
  fi
  builtin printf '\e]133;A\a'
  # Install the line-editor hooks once, after .zshrc so plugins don't clobber them.
  if (( ! _wicterm_zle_hooked )); then
    _wicterm_zle_hooked=1
    autoload -Uz add-zle-hook-widget 2>/dev/null && {
      add-zle-hook-widget line-init _wicterm_edit
      add-zle-hook-widget line-pre-redraw _wicterm_edit
    }
  fi
}

# Report the cursor index and buffer length (in characters) on every redraw.
_wicterm_edit() {
  builtin printf '\e]133;X;c=%d;l=%d\a' "$CURSOR" "${#BUFFER}"
}

_wicterm_preexec() {
  _wicterm_running=1
  local cmd="${1//[[:cntrl:]]/ }"
  builtin printf '\e]133;C;cmdline=%s\a' "$cmd"
}

# Run first so $? is the command's exit status.
precmd_functions=(_wicterm_precmd ${precmd_functions[@]})
preexec_functions+=(_wicterm_preexec)
