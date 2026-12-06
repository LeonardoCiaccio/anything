#!/usr/bin/python3
"""The same as drop_target_gtk.py with the other toolkit (Qt 5), which
speaks the drag protocol of X11 in its own words.

    drop_target_qt.py <file to write to> <x> <y>
"""
import sys

from PyQt5 import QtCore, QtWidgets

out, x, y = sys.argv[1], int(sys.argv[2]), int(sys.argv[3])


def note(line):
    with open(out, "a", encoding="utf-8") as notes:
        notes.write(line + "\n")


class Target(QtWidgets.QLabel):
    def __init__(self):
        super().__init__("drop here")
        self.setWindowTitle("DropTarget")
        self.setAcceptDrops(True)
        self.resize(300, 300)

    def dragEnterEvent(self, event):
        note("over")
        if event.mimeData().hasUrls():
            event.setDropAction(QtCore.Qt.CopyAction)
            event.accept()

    def dragMoveEvent(self, event):
        if event.mimeData().hasUrls():
            event.setDropAction(QtCore.Qt.CopyAction)
            event.accept()

    def dragLeaveEvent(self, _event):
        note("left")

    def dropEvent(self, event):
        for url in event.mimeData().urls():
            note("uri " + url.toString(QtCore.QUrl.FullyEncoded))
        note("action copy")
        note("forms " + " ".join(sorted(event.mimeData().formats())))
        event.setDropAction(QtCore.Qt.CopyAction)
        event.accept()


app = QtWidgets.QApplication(sys.argv)
target = Target()
target.show()
target.move(x, y)
app.exec_()
