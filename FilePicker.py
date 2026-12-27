import os
import shutil
from pathlib import Path

from PyQt6.QtCore import QEventLoop, QProcess, QUrl
from PyQt6.QtGui import QGuiApplication
from PyQt6.QtWidgets import QFileDialog


def choose_paths(parent, caption, mode, file_filter="", initial=""):
    """Return local paths selected in the desktop's file picker."""
    kde = "KDE" in os.environ.get("XDG_CURRENT_DESKTOP", "").upper().split(":")
    helper = shutil.which("kdialog") if kde else None
    if helper:
        command = {"open": "--getopenfilename", "many": "--getopenurl",
                   "folder": "--getexistingdirectory", "save": "--getsavefilename"}[mode]
        args = ["--title", caption]
        window = parent.window()
        if QGuiApplication.platformName() == "xcb":
            args += ["--attach", str(int(window.winId()))]
        if mode == "many":
            args += ["--multiple", "--separate-output"]
        args += [command, str(Path(initial).absolute() if initial else Path.home())]
        if file_filter:
            args.append(file_filter)

        process = QProcess(parent)
        loop = QEventLoop()
        process.finished.connect(loop.quit)
        process.start(helper, args)
        started = process.waitForStarted()
        if started:
            window.setEnabled(False)
            try:
                if process.state() != QProcess.ProcessState.NotRunning:
                    loop.exec()
            finally:
                window.setEnabled(True)
            data = bytes(process.readAllStandardOutput()).removesuffix(b"\n")
            success = process.exitStatus() == QProcess.ExitStatus.NormalExit
            code = process.exitCode()
            process.deleteLater()
            if success and code == 1:
                return []
            if success and code == 0:
                if mode == "many":
                    urls = (QUrl.fromEncoded(line) for line in data.split(b"\n"))
                    return [url.toLocalFile() for url in urls if url.isLocalFile()]
                return [os.fsdecode(data)] if data else []
        else:
            process.deleteLater()

    if mode == "many":
        return QFileDialog.getOpenFileNames(parent, caption, initial, file_filter)[0]
    if mode == "folder":
        path = QFileDialog.getExistingDirectory(parent, caption, initial)
    elif mode == "save":
        path = QFileDialog.getSaveFileName(parent, caption, initial, file_filter)[0]
    else:
        path = QFileDialog.getOpenFileName(parent, caption, initial, file_filter)[0]
    return [path] if path else []


def choose_path(*args, **kwargs):
    return next(iter(choose_paths(*args, **kwargs)), "")
