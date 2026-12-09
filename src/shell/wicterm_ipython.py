# wicterm: IPython cells as wicterm cells.
#
# Written by wicterm (shell.ipython = true in ~/.config/wicterm/config.toml)
# and rewritten when wicterm changes it. Outside a wicterm tab, and in
# Jupyter kernels, it does nothing. To stop it, set shell.ipython = false
# and delete this file.
#
# Each cell is reported to the terminal with the shell integration's marks
# (OSC 133), tagged src=ipython and with its In [n] number, so the sidebar
# lists it under the `ipython` command that runs it.


def _wicterm_ipython():
    import atexit
    import os
    import sys
    from urllib.parse import quote

    if not os.environ.get("WICTERM_TAB"):
        return
    try:
        from IPython import get_ipython
        from IPython.terminal.interactiveshell import TerminalInteractiveShell
    except Exception:
        return
    ip = get_ipython()
    if not isinstance(ip, TerminalInteractiveShell) or getattr(ip, "_wicterm_cells", False):
        return
    out = sys.__stdout__
    if out is None or not out.isatty():
        return
    ip._wicterm_cells = True
    # The number of the next cell, as its prompt shows it. Taken between
    # cells: IPython 9 counts a cell before pre_run_cell, 8 after it.
    state = {"open": False, "next": ip.execution_count}

    def mark(s):
        try:
            out.write("\x1b]133;" + s + "\x07")
            out.flush()
        except Exception:
            pass

    def pre(info=None):
        if not getattr(info, "store_history", True):
            return
        code = (getattr(info, "raw_cell", "") or "").rstrip()
        if not code.strip():
            return
        # The terminal keeps a few KB of a mark: long cells are cut.
        mark("C;src=ipython;cell=%d;cmdline_url=%s" % (state["next"], quote(code[:2000], safe="")))
        state["open"] = True

    def post(result=None):
        state["next"] = ip.execution_count
        if not state["open"]:
            return
        state["open"] = False
        mark("D;%d;src=ipython" % (0 if getattr(result, "success", True) else 1))

    def bye():
        if state["open"]:
            state["open"] = False
            mark("D;0;src=ipython")

    ip.events.register("pre_run_cell", pre)
    ip.events.register("post_run_cell", post)
    atexit.register(bye)


try:
    _wicterm_ipython()
except Exception:
    pass
del _wicterm_ipython
