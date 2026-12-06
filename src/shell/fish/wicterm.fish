# wicterm shell integration for fish (loaded from vendor_conf.d).
status is-interactive; or exit
set -q _WICTERM_INTEGRATED; and exit
set -g _WICTERM_INTEGRATED 1

function _wicterm_preexec --on-event fish_preexec
    set -l cmd (string replace -ra '[[:cntrl:]]' ' ' -- $argv[1])
    printf '\e]133;C;cmdline=%s\a' "$cmd"
end

function _wicterm_postexec --on-event fish_postexec
    printf '\e]133;D;%s\a' $status
end

function _wicterm_prompt --on-event fish_prompt
    printf '\e]133;A\a'
end
