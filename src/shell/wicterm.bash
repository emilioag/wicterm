# wicterm shell integration for bash (loaded with --rcfile).
if [[ -z "${WICTERM_BASH_BOOTSTRAPPED-}" ]]; then
  WICTERM_BASH_BOOTSTRAPPED=1
  # Emulate a login shell's startup files, then the user's bashrc.
  [[ -f /etc/profile ]] && . /etc/profile
  if [[ -f ~/.bash_profile ]]; then . ~/.bash_profile
  elif [[ -f ~/.bash_login ]]; then . ~/.bash_login
  elif [[ -f ~/.profile ]]; then . ~/.profile
  fi
  [[ -f ~/.bashrc ]] && . ~/.bashrc
fi
[[ -n "${_WICTERM_INTEGRATED-}" ]] && return
_WICTERM_INTEGRATED=1
_wicterm_running=0
_wicterm_in_prompt=0

_wicterm_preexec() {
  [[ "$_wicterm_in_prompt" == 1 || "$_wicterm_running" == 1 ]] && return
  [[ "$BASH_COMMAND" == "_wicterm_precmd"* ]] && return
  _wicterm_running=1
  local cmd
  cmd=$(HISTTIMEFORMAT= builtin history 1 | sed 's/^ *[0-9]* *//')
  cmd="${cmd//[[:cntrl:]]/ }"
  builtin printf '\e]133;C;cmdline=%s\a' "$cmd"
}

_wicterm_precmd() {
  local ret=$?
  _wicterm_in_prompt=1
  if [[ "$_wicterm_running" == 1 ]]; then
    builtin printf '\e]133;D;%s\a' "$ret"
    _wicterm_running=0
  fi
  builtin printf '\e]133;A\a'
  _wicterm_in_prompt=0
}

trap '_wicterm_preexec' DEBUG
PROMPT_COMMAND="_wicterm_precmd${PROMPT_COMMAND:+; $PROMPT_COMMAND}"
