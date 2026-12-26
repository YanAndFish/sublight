"""What script/sublight/release and script/sublight/check_release have in common."""

from __future__ import annotations

import os
import signal
import subprocess
import sys
from contextlib import contextmanager
from pathlib import Path

PRODUCT_NAME = "Sublight"
APP_NAME = f"{PRODUCT_NAME}.app"

MACH_O_MAGICS = {
    bytes.fromhex(magic)
    for magic in ("feedface", "cefaedfe", "feedfacf", "cffaedfe", "cafebabe", "cafebabf")
}


def name_in_app(license_file):
    """The name that a license file of the repository has in the app. macOS opens a file with no
    extension by its mode: on a volume that stores no modes, such as exFAT, every file is
    executable, and the file opens in Terminal, which runs it."""
    return f"{license_file}.txt"


def files_in(app):
    for folder, _, names in os.walk(app):
        for path in (Path(folder, name) for name in sorted(names)):
            if path.is_file() and not path.is_symlink():
                yield path


def is_mach_o(path):
    with path.open("rb") as file:
        return file.read(4) in MACH_O_MAGICS


# Ctrl-C, `kill`, and closing the terminal.
STOP_SIGNALS = (signal.SIGINT, signal.SIGTERM, signal.SIGHUP)


def ignore_stop_signals():
    """Commands started after this ignore the signals too."""
    for number in STOP_SIGNALS:
        signal.signal(number, signal.SIG_IGN)


def exit_on_stop_signals():
    """Make the first stop signal raise SystemExit, so that `finally` blocks run, and ignore the
    rest, so that they run to the end. By default Python does the former only for SIGINT."""
    def stop(number, _frame):
        ignore_stop_signals()
        sys.exit(128 + number)

    for number in STOP_SIGNALS:
        # nohup starts a command with SIGHUP ignored.
        if signal.getsignal(number) != signal.SIG_IGN:
            signal.signal(number, stop)


@contextmanager
def stop_signals_held():
    """Deliver a stop signal only after the block. Commands started in the block do not get it
    either, unless they unblock it, as gh does."""
    before = signal.pthread_sigmask(signal.SIG_BLOCK, STOP_SIGNALS)
    try:
        yield
    finally:
        signal.pthread_sigmask(signal.SIG_SETMASK, before)


@contextmanager
def stop_signals_delivered():
    """Within stop_signals_held, deliver a stop signal during this block, or one that is waiting at
    its start."""
    before = signal.pthread_sigmask(signal.SIG_UNBLOCK, STOP_SIGNALS)
    try:
        yield
    finally:
        signal.pthread_sigmask(signal.SIG_SETMASK, before)


def reset_stop_signals():
    """Undo what this script inherited. A shell starts background commands with SIGINT ignored."""
    for number in STOP_SIGNALS:
        signal.signal(number, signal.default_int_handler)


def exit_status(command, **options):
    """Run `command`. If a signal stops this script, stop the command too and wait until it has
    cleaned up. subprocess.run would kill it after 0.25 seconds."""
    with subprocess.Popen(command, **options) as process:
        try:
            return process.wait()
        except BaseException:
            process.terminate()
            process.wait()
            raise
