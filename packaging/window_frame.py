"""The frame of the main window of a running client on Windows, read and used through the messages
that Windows sends to the window (ADR 0703), and the key of the identity of its notifications
(ADR 0742). Windows only."""
import contextlib
import ctypes
import time
import winreg
from contextlib import contextmanager
from ctypes import wintypes

user32 = ctypes.WinDLL("user32", use_last_error=True)
user32.SendMessageW.restype = ctypes.c_ssize_t
user32.SendMessageW.argtypes = [wintypes.HWND, wintypes.UINT, wintypes.WPARAM, wintypes.LPARAM]
user32.GetDpiForWindow.argtypes = [wintypes.HWND]
user32.GetDpiForWindow.restype = wintypes.UINT
ENUM = ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)

WM_CLOSE = 0x0010
WM_NCHITTEST = 0x0084
WM_NCLBUTTONDOWN = 0x00A1
WM_NCLBUTTONUP = 0x00A2
WM_NCLBUTTONDBLCLK = 0x00A3
WM_MOUSEMOVE = 0x0200
HTCLIENT, HTCAPTION, HTMINBUTTON, HTMAXBUTTON, HTCLOSE = 1, 2, 8, 9, 20
HTLEFT, HTRIGHT, HTTOP, HTTOPRIGHT, HTBOTTOM, HTBOTTOMLEFT, HTBOTTOMRIGHT = 10, 11, 12, 14, 15, 16, 17
MONITOR_DEFAULTTONEAREST = 2


class MONITORINFO(ctypes.Structure):
    _fields_ = [("cbSize", wintypes.DWORD), ("rcMonitor", wintypes.RECT), ("rcWork", wintypes.RECT),
                ("dwFlags", wintypes.DWORD)]


user32.MonitorFromWindow.restype = wintypes.HMONITOR
user32.MonitorFromWindow.argtypes = [wintypes.HWND, wintypes.DWORD]
SW_RESTORE = 9

# The strip and its buttons in pixels at 96 dots per inch (crates/client/src/shell/title_bar.rs).
STRIP_HEIGHT = 32
BUTTON_WIDTH = 46

IDENTITY_PARENT = r"Software\Classes\AppUserModelId"
IDENTITY_KEY = IDENTITY_PARENT + r"\chat.junto.Junto"


def windows_of(process_id):
    """The visible top-level windows of a process."""
    found = []

    def visit(window, _):
        owner = wintypes.DWORD()
        user32.GetWindowThreadProcessId(window, ctypes.byref(owner))
        if owner.value == process_id and user32.IsWindowVisible(window):
            found.append(window)
        return True

    user32.EnumWindows(ENUM(visit), 0)
    return found


def until(what, condition, seconds=60):
    """Reads `condition` until it holds; fails after `seconds`."""
    deadline = time.monotonic() + seconds
    while True:
        value = condition()
        if value:
            return value
        if time.monotonic() > deadline:
            raise AssertionError(f"{what}: not within {seconds} seconds")
        time.sleep(0.1)


def lparam(x, y):
    return ((y & 0xFFFF) << 16) | (x & 0xFFFF)


class Frame:
    """The main window of a client process."""

    def __init__(self, process_id):
        self.window = until("the window of the client is shown", lambda: (windows_of(process_id) or [None])[0])

    def scale(self):
        return user32.GetDpiForWindow(self.window) / 96

    def client_size(self):
        rect = wintypes.RECT()
        user32.GetClientRect(self.window, ctypes.byref(rect))
        return rect.right - rect.left, rect.bottom - rect.top

    def client_width(self):
        return self.client_size()[0]

    def client_on_screen(self):
        """The client area in coordinates of the screen: left, top, right, bottom."""
        width, height = self.client_size()
        left, top = self.screen((0, 0))
        return left, top, left + width, top + height

    def work_area(self):
        """The work area of the monitor of the window: the screen without the taskbar."""
        info = MONITORINFO()
        info.cbSize = ctypes.sizeof(MONITORINFO)
        user32.GetMonitorInfoW(user32.MonitorFromWindow(self.window, MONITOR_DEFAULTTONEAREST),
                               ctypes.byref(info))
        work = info.rcWork
        return work.left, work.top, work.right, work.bottom

    def points(self):
        """Points of the client area, in physical pixels: the middle of each button, of the empty
        part of the strip and of the content under it."""
        scale, width = self.scale(), self.client_width()
        middle = round(STRIP_HEIGHT / 2 * scale)
        button = lambda index: round(width - (index + 0.5) * BUTTON_WIDTH * scale)
        return {
            HTCLOSE: (button(0), middle),
            HTMAXBUTTON: (button(1), middle),
            HTMINBUTTON: (button(2), middle),
            HTCAPTION: (width // 3, middle),
            HTCLIENT: (width // 3, round(200 * scale)),
        }

    def screen(self, point):
        position = wintypes.POINT(*point)
        user32.ClientToScreen(self.window, ctypes.byref(position))
        return position.x, position.y

    def point_at(self, point):
        """Puts the pointer at this point of the client area. gpui answers the hit test from the
        position of its last pointer event, and Windows sends the window a pointer event with the
        position of the cursor of the desktop when the window appears or changes its size under
        it, so the cursor of the desktop moves there too."""
        user32.SetCursorPos(*self.screen(point))
        user32.SendMessageW(self.window, WM_MOUSEMOVE, 0, lparam(*point))

    def hit_test(self, point):
        """What the window answers Windows for a pointer at this point of its client area."""
        self.point_at(point)
        return user32.SendMessageW(self.window, WM_NCHITTEST, 0, lparam(*self.screen(point)))

    def hit_test_on_screen(self, x, y):
        """What the window answers for a pointer at this point of the screen, outside its client
        area: the borders of the frame of the system."""
        position = wintypes.POINT(x, y)
        user32.ScreenToClient(self.window, ctypes.byref(position))
        self.point_at((position.x, position.y))
        return user32.SendMessageW(self.window, WM_NCHITTEST, 0, lparam(x, y))

    def press(self, area, point, double=False):
        """A press of the left button on a part of the frame, as Windows reports it."""
        position = lparam(*self.screen(point))
        self.point_at(point)
        if double:
            user32.SendMessageW(self.window, WM_NCLBUTTONDBLCLK, area, position)
        else:
            user32.SendMessageW(self.window, WM_NCLBUTTONDOWN, area, position)
            user32.SendMessageW(self.window, WM_NCLBUTTONUP, area, position)

    def maximized(self):
        return bool(user32.IsZoomed(self.window))

    def minimized(self):
        return bool(user32.IsIconic(self.window))

    def restore(self):
        user32.ShowWindow(self.window, SW_RESTORE)


def check_frame(process_id, expect):
    """The strip answers the hit test of Windows with its buttons and its title area, and a press
    on each button and a double press on the strip act as on every window. At a first start the
    dialog of the first start is open over the columns, so the strip is tested under a layer."""
    frame = Frame(process_id)
    cursor = wintypes.POINT()
    user32.GetCursorPos(ctypes.byref(cursor))
    try:
        check_controls(frame, expect)
    finally:
        user32.SetCursorPos(cursor.x, cursor.y)


def check_controls(frame, expect):
    def answering(area, what):
        """The points of the window once it answers `area` at the point of that area, read again
        at each test: Windows can report a new state of the window before its new size."""
        until(what, lambda: frame.hit_test(frame.points()[area]) == area)
        return frame.points()

    # The window draws the strip after its first frame; until then gpui answers no area.
    points = answering(HTCLOSE, "the window answers the hit test of its close button")
    # The window can still handle the pointer event of the point before, whose position gpui then
    # answers for once.
    for area, point in points.items():
        until(f"the hit test at {point} answers {area}", lambda: frame.hit_test(point) == area, 10)
    # A window that is not maximized resizes from the top rows of the strip, as from the top
    # border of the frame of the system, and from the borders of the frame on the other sides.
    width = frame.client_width()
    for area, point in [(HTTOP, (width // 2, 2)), (HTTOP, (points[HTCLOSE][0], 2)),
                        (HTTOPRIGHT, (width - 1, 2))]:
        answer = frame.hit_test(point)
        expect(answer == area, f"the hit test at {point} answers {answer}, not {area}")
    left, top, right, bottom = frame.client_on_screen()
    middle_x, middle_y = (left + right) // 2, (top + bottom) // 2
    for area, (x, y) in [(HTLEFT, (left - 2, middle_y)), (HTRIGHT, (right + 1, middle_y)),
                         (HTBOTTOM, (middle_x, bottom + 1)), (HTBOTTOMLEFT, (left - 2, bottom + 1)),
                         (HTBOTTOMRIGHT, (right + 1, bottom + 1))]:
        answer = frame.hit_test_on_screen(x, y)
        expect(answer == area, f"the hit test at ({x}, {y}) of the screen answers {answer}, not {area}")
    frame.press(HTCAPTION, points[HTCAPTION], double=True)
    until("a double press on the strip maximizes the window", frame.maximized, 10)
    points = answering(HTCAPTION, "the maximized window answers the hit test of its strip")
    frame.press(HTCAPTION, points[HTCAPTION], double=True)
    until("a second double press on the strip restores the window", lambda: not frame.maximized(), 10)
    points = answering(HTMAXBUTTON, "the restored window answers the hit test of its maximize button")
    frame.press(HTMAXBUTTON, points[HTMAXBUTTON])
    until("the maximize button maximizes the window", frame.maximized, 10)
    points = answering(HTMAXBUTTON, "the restore button is where the maximize button was")
    # Maximized, the window fills the work area of its monitor and leaves the taskbar free, and
    # the top row of the screen at the close button closes the window.
    expect(frame.client_on_screen() == frame.work_area(),
           f"the maximized client area {frame.client_on_screen()} is not the work area {frame.work_area()}")
    top_close = (points[HTCLOSE][0], 0)
    answer = frame.hit_test(top_close)
    expect(answer == HTCLOSE, f"the hit test of the maximized window at {top_close} answers {answer}, not {HTCLOSE}")
    frame.press(HTMAXBUTTON, points[HTMAXBUTTON])
    until("the restore button restores the window", lambda: not frame.maximized(), 10)
    points = answering(HTMINBUTTON, "the restored window answers the hit test of its minimize button")
    frame.press(HTMINBUTTON, points[HTMINBUTTON])
    until("the minimize button minimizes the window", frame.minimized, 10)
    frame.restore()
    until("the window is restored", lambda: not frame.minimized(), 10)
    points = answering(HTCLOSE, "the window answers the hit test of its close button after the restore")
    frame.press(HTCLOSE, points[HTCLOSE])


def identity():
    """The values of the key of the identity of the notifications, or None without the key."""
    try:
        with winreg.OpenKey(winreg.HKEY_CURRENT_USER, IDENTITY_KEY) as key:
            values, index = {}, 0
            while True:
                try:
                    name, value, kind = winreg.EnumValue(key, index)
                except OSError:
                    return values
                values[name] = (value, kind)
                index += 1
    except FileNotFoundError:
        return None


@contextmanager
def kept_identity():
    """Restores the key of the identity of the notifications as it was, also after a failure: the
    client writes it at each start, and a check leaves no key of its own behind (ADR 0915)."""
    saved = identity()
    try:
        winreg.CloseKey(winreg.OpenKey(winreg.HKEY_CURRENT_USER, IDENTITY_PARENT))
        parent = True
    except FileNotFoundError:
        parent = False
    try:
        yield saved
    finally:
        with contextlib.suppress(FileNotFoundError):
            winreg.DeleteKey(winreg.HKEY_CURRENT_USER, IDENTITY_KEY)
        # The client created the parent on an account that had none; it is left only when another
        # program wrote a key into it meanwhile (DeleteKey refuses a key with subkeys).
        if not parent:
            with contextlib.suppress(OSError):
                winreg.DeleteKey(winreg.HKEY_CURRENT_USER, IDENTITY_PARENT)
        if saved is not None:
            with winreg.CreateKey(winreg.HKEY_CURRENT_USER, IDENTITY_KEY) as key:
                for name, (value, kind) in saved.items():
                    winreg.SetValueEx(key, name, 0, kind, value)


UNINSTALL_KEY = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Junto"


def uninstall_entry():
    """The values of the entry of Junto in the list of installed programs, or None (ADR 0728)."""
    try:
        with winreg.OpenKey(winreg.HKEY_CURRENT_USER, UNINSTALL_KEY) as key:
            values, index = {}, 0
            while True:
                try:
                    name, value, kind = winreg.EnumValue(key, index)
                except OSError:
                    return values
                values[name] = (value, kind)
                index += 1
    except FileNotFoundError:
        return None


@contextmanager
def kept_uninstall_entry():
    """Restores the entry of Junto in the list of installed programs as it was, also after a
    failure: the setup program writes it, and a check leaves no key of its own behind (ADR 0915)."""
    saved = uninstall_entry()
    try:
        yield saved
    finally:
        with contextlib.suppress(FileNotFoundError):
            winreg.DeleteKey(winreg.HKEY_CURRENT_USER, UNINSTALL_KEY)
        if saved is not None:
            with winreg.CreateKey(winreg.HKEY_CURRENT_USER, UNINSTALL_KEY) as key:
                for name, (value, kind) in saved.items():
                    winreg.SetValueEx(key, name, 0, kind, value)


SCHEME_KEY = r"Software\Classes\junto"


def registry_tree(path):
    try:
        with winreg.OpenKey(winreg.HKEY_CURRENT_USER, path) as key:
            children, values, _ = winreg.QueryInfoKey(key)
            return ([winreg.EnumValue(key, index) for index in range(values)],
                    {name: registry_tree(path + "\\" + name)
                     for name in (winreg.EnumKey(key, index) for index in range(children))})
    except FileNotFoundError:
        return None


def remove_registry_tree(path):
    try:
        with winreg.OpenKey(winreg.HKEY_CURRENT_USER, path) as key:
            children = winreg.QueryInfoKey(key)[0]
            names = [winreg.EnumKey(key, index) for index in range(children)]
        for name in names:
            remove_registry_tree(path + "\\" + name)
        winreg.DeleteKey(winreg.HKEY_CURRENT_USER, path)
    except FileNotFoundError:
        pass


def restore_registry_tree(path, saved):
    if saved is None:
        return
    values, children = saved
    with winreg.CreateKey(winreg.HKEY_CURRENT_USER, path) as key:
        for name, value, kind in values:
            winreg.SetValueEx(key, name, 0, kind, value)
    for name, child in children.items():
        restore_registry_tree(path + "\\" + name, child)


@contextmanager
def kept_scheme():
    """Restore the existing URL handler and all of its subkeys after the setup check."""
    saved = registry_tree(SCHEME_KEY)
    try:
        yield saved
    finally:
        remove_registry_tree(SCHEME_KEY)
        restore_registry_tree(SCHEME_KEY, saved)


BROWSER_HOST_KEY = r"Software\Google\Chrome\NativeMessagingHosts\junto.browser"


@contextmanager
def kept_browser_host():
    """Restores the registry value that names the host of the browser extension to Chrome
    (ADR 0738) as it was, and removes the parent keys that the account did not have (ADR 0915)."""
    saved = registry_tree(BROWSER_HOST_KEY)
    parents = [BROWSER_HOST_KEY.rsplit("\\", count)[0] for count in (1, 2, 3)]
    absent = [parent for parent in parents if registry_tree(parent) is None]
    try:
        yield saved
    finally:
        remove_registry_tree(BROWSER_HOST_KEY)
        restore_registry_tree(BROWSER_HOST_KEY, saved)
        for parent in absent:
            with contextlib.suppress(OSError):
                winreg.DeleteKey(winreg.HKEY_CURRENT_USER, parent)
