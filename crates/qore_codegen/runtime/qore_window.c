/* Library functions for a window that shows a web page. On Windows the page is
 * drawn by WebView2, which Windows brings along. The window belongs to this
 * program: its icon and its color are there at once, and the page follows. */
#ifdef _WIN32
#include <shellapi.h>
#include <objbase.h>

/* WebView2 is a COM library. These are the places in its interfaces that are
 * used here, counted from QueryInterface, as its header `WebView2.h` has them. */
typedef struct com {
    void **does;
} com;
#define COM(type, object, place) ((HRESULT(STDMETHODCALLTYPE *) type)(object)->does[place])
enum {
    QUERY = 0, RELEASE = 2,
    ENVIRONMENT_CREATE_CONTROLLER = 3,
    CONTROLLER_PUT_BOUNDS = 6, CONTROLLER_MOVE_FOCUS = 12, CONTROLLER_MOVED = 23, CONTROLLER_CLOSE = 24, CONTROLLER_GET_VIEW = 25,
    CONTROLLER2_PUT_COLOR = 27,
    VIEW_GET_SETTINGS = 3, VIEW_NAVIGATE = 5, VIEW_ON_LOADED = 15, VIEW_ON_FAILED = 25, VIEW_RELOAD = 31, VIEW_ON_NEW_WINDOW = 44,
    VIEW_ON_TITLE = 46, VIEW_GET_TITLE = 48, VIEW_ON_CLOSE = 59,
    SETTINGS_PUT_STATUS_BAR = 10, SETTINGS3_PUT_BROWSER_KEYS = 24,
    NEW_WINDOW_GET_URI = 3, NEW_WINDOW_PUT_HANDLED = 6,
    FAILED_GET_KIND = 3,
};
static const GUID IID_unknown = {0x00000000, 0, 0, {0xC0, 0, 0, 0, 0, 0, 0, 0x46}};
static const GUID IID_controller2 = {0xc979903e, 0xd4ca, 0x4228, {0x92, 0xeb, 0x47, 0xee, 0x3f, 0xa9, 0x6e, 0xab}};
static const GUID IID_settings3 = {0xfdb5ab74, 0xaf33, 0x4854, {0x84, 0xf0, 0x0a, 0x63, 0x1d, 0xeb, 0x5e, 0xba}};

/* The window. Only its own thread touches more than `open` and `ready`. */
static struct {
    volatile LONG open;
    HANDLE ready; /* Set when the page can be shown, or never will be. */
    bool works, shown;
    wchar_t *title, *address, *data, *library;
    int width, height;
    COLORREF color;
    HWND handle;
    com *controller, *view;
    uint32_t *icon; /* Blue, green, red and alpha of the program's icon. */
    int icon_size;
    DWORD started;
} window;

static void window_bounds(void) {
    if (!window.controller) return;
    RECT area;
    GetClientRect(window.handle, &area);
    /* The page gets its size at once, but waits out of sight until it is there. */
    if (!window.shown) OffsetRect(&area, -area.right - 100, 0);
    COM((com *, RECT), window.controller, CONTROLLER_PUT_BOUNDS)(window.controller, area);
}

/* What WebView2 calls back: an object with one function. */
enum { ON_ENVIRONMENT, ON_CONTROLLER, ON_LOADED, ON_FAILED, ON_NEW_WINDOW, ON_TITLE, ON_CLOSE };
typedef struct {
    void **does;
    GUID id;
} listener;
static listener listeners[];

static HRESULT STDMETHODCALLTYPE listener_query(listener *me, const GUID *id, void **out) {
    bool mine = !memcmp(id, &IID_unknown, sizeof *id) || !memcmp(id, &me->id, sizeof *id);
    *out = mine ? me : NULL;
    return mine ? S_OK : E_NOINTERFACE;
}

/* They live as long as the program. */
static ULONG STDMETHODCALLTYPE listener_count(listener *me) {
    (void)me;
    return 1;
}

static void listen_to(com *view, int place, int what) {
    int64_t token;
    COM((com *, listener *, int64_t *), view, place)(view, &listeners[what], &token);
}

static void window_failed(void) {
    if (!window.works) DestroyWindow(window.handle);
}

static void on_controller(com *controller) {
    COM((com *), controller, 1)(controller); /* AddRef */
    window.controller = controller;
    com *more = NULL;
    COM((com *, const GUID *, com **), controller, QUERY)(controller, &IID_controller2, &more);
    if (more) {
        /* Alpha, red, green, blue. */
        struct { BYTE a, r, g, b; } color = {255, GetRValue(window.color), GetGValue(window.color), GetBValue(window.color)};
        ((HRESULT(STDMETHODCALLTYPE *)(com *, uint32_t))more->does[CONTROLLER2_PUT_COLOR])(more, *(uint32_t *)&color);
        COM((com *), more, RELEASE)(more);
    }
    window_bounds();
    COM((com *, com **), controller, CONTROLLER_GET_VIEW)(controller, &window.view);
    com *view = window.view, *settings = NULL;
    if (!view) {
        window_failed();
        return;
    }
    COM((com *, com **), view, VIEW_GET_SETTINGS)(view, &settings);
    if (settings) {
        COM((com *, BOOL), settings, SETTINGS_PUT_STATUS_BAR)(settings, FALSE);
        com *keys = NULL;
        COM((com *, const GUID *, com **), settings, QUERY)(settings, &IID_settings3, &keys);
        if (keys) {
            /* F5, Ctrl+P and the like belong to the page. */
            COM((com *, BOOL), keys, SETTINGS3_PUT_BROWSER_KEYS)(keys, FALSE);
            COM((com *), keys, RELEASE)(keys);
        }
        COM((com *), settings, RELEASE)(settings);
    }
    listen_to(view, VIEW_ON_LOADED, ON_LOADED);
    listen_to(view, VIEW_ON_FAILED, ON_FAILED);
    listen_to(view, VIEW_ON_NEW_WINDOW, ON_NEW_WINDOW);
    listen_to(view, VIEW_ON_TITLE, ON_TITLE);
    listen_to(view, VIEW_ON_CLOSE, ON_CLOSE);
    window.works = SUCCEEDED(COM((com *, const wchar_t *), view, VIEW_NAVIGATE)(view, window.address));
    if (!window.works) window_failed();
    SetEvent(window.ready);
}

/* The first is the result or the sender, the second what it is about. */
static HRESULT STDMETHODCALLTYPE listener_call(listener *me, void *first, com *about) {
    wchar_t *words = NULL;
    /* The window may be gone when an answer comes. */
    if (!window.handle) return S_OK;
    switch ((int)(me - listeners)) {
    case ON_ENVIRONMENT:
        if (FAILED((HRESULT)(intptr_t)first) || !about ||
            FAILED(COM((com *, HWND, listener *), about, ENVIRONMENT_CREATE_CONTROLLER)(about, window.handle, &listeners[ON_CONTROLLER])))
            window_failed();
        break;
    case ON_CONTROLLER:
        if (FAILED((HRESULT)(intptr_t)first) || !about) window_failed();
        else on_controller(about);
        break;
    case ON_LOADED:
        if (!window.shown) {
            window.shown = true;
            KillTimer(window.handle, 1);
            window_bounds();
            COM((com *, int), window.controller, CONTROLLER_MOVE_FOCUS)(window.controller, 0);
        }
        break;
    case ON_FAILED: {
        int kind = 0;
        COM((com *, int *), about, FAILED_GET_KIND)(about, &kind);
        if (kind == 0) DestroyWindow(window.handle); /* All of it has ended. */
        else if (kind == 1) COM((com *), window.view, VIEW_RELOAD)(window.view);
        break;
    }
    case ON_NEW_WINDOW:
        /* Links to other places belong in the person's browser. */
        COM((com *, BOOL), about, NEW_WINDOW_PUT_HANDLED)(about, TRUE);
        COM((com *, wchar_t **), about, NEW_WINDOW_GET_URI)(about, &words);
        if (words && (!wcsncmp(words, L"https://", 8) || !wcsncmp(words, L"http://", 7))) ShellExecuteW(NULL, L"open", words, NULL, NULL, SW_SHOWNORMAL);
        break;
    case ON_TITLE:
        COM((com *, wchar_t **), window.view, VIEW_GET_TITLE)(window.view, &words);
        if (words && *words) SetWindowTextW(window.handle, words);
        break;
    case ON_CLOSE:
        PostMessageW(window.handle, WM_CLOSE, 0, 0);
        break;
    }
    if (words) CoTaskMemFree(words);
    return S_OK;
}

static void *listener_does[] = {(void *)listener_query, (void *)listener_count, (void *)listener_count, (void *)listener_call};
static listener listeners[] = {
    {listener_does, {0x4E8A3389, 0xC9D8, 0x4BD2, {0xB6, 0xB5, 0x12, 0x4F, 0xEE, 0x6C, 0xC1, 0x4D}}},
    {listener_does, {0x6C4819F3, 0xC9B7, 0x4260, {0x81, 0x27, 0xC9, 0xF5, 0xBD, 0xE7, 0xF6, 0x8C}}},
    {listener_does, {0xd33a35bf, 0x1c49, 0x4f98, {0x93, 0xab, 0x00, 0x6e, 0x05, 0x33, 0xfe, 0x1c}}},
    {listener_does, {0x79e0aea4, 0x990b, 0x42d9, {0xaa, 0x1d, 0x0f, 0xcc, 0x2e, 0x5b, 0xc7, 0xf1}}},
    {listener_does, {0xd4c185fe, 0xc81c, 0x4989, {0x97, 0xaf, 0x2d, 0x3f, 0xa7, 0xab, 0x56, 0x51}}},
    {listener_does, {0xf5f2b923, 0x953e, 0x4042, {0x9f, 0x95, 0xf3, 0xa1, 0x18, 0xe1, 0xaf, 0xd4}}},
    {listener_does, {0x5c19e9e0, 0x092f, 0x486b, {0xaf, 0xfa, 0xca, 0x82, 0x31, 0x91, 0x30, 0x39}}},
};

/* ----- the first moment ----- */

static UINT window_dpi(HWND handle) {
    HDC dc = GetDC(handle);
    UINT (WINAPI *ask)(HWND) = (UINT(WINAPI *)(HWND))(void *)GetProcAddress(GetModuleHandleW(L"user32.dll"), "GetDpiForWindow");
    UINT dpi = ask && handle ? ask(handle) : (UINT)GetDeviceCaps(dc, LOGPIXELSX);
    ReleaseDC(handle, dc);
    return dpi ? dpi : 96;
}

static HBITMAP picture(HDC dc, int width, int height, uint32_t **pixels) {
    BITMAPINFO about = {.bmiHeader = {.biSize = sizeof(BITMAPINFOHEADER), .biWidth = width, .biHeight = -height, .biPlanes = 1, .biBitCount = 32}};
    return CreateDIBSection(dc, &about, DIB_RGB_COLORS, (void **)pixels, NULL, 0);
}

/* The icon of this program as pixels, `size` on each side. */
static void load_icon(int size) {
    free(window.icon);
    window.icon = NULL;
    window.icon_size = size;
    HICON icon = LoadImageW(GetModuleHandleW(NULL), MAKEINTRESOURCEW(1), IMAGE_ICON, size, size, 0);
    if (!icon) return;
    ICONINFO parts;
    if (GetIconInfo(icon, &parts)) {
        HDC dc = GetDC(NULL);
        BITMAPINFO about = {.bmiHeader = {.biSize = sizeof(BITMAPINFOHEADER), .biWidth = size, .biHeight = -size, .biPlanes = 1, .biBitCount = 32}};
        uint32_t *pixels = calloc((size_t)size * size, 4);
        if (pixels && parts.hbmColor && GetDIBits(dc, parts.hbmColor, 0, size, pixels, &about, DIB_RGB_COLORS)) window.icon = pixels;
        else free(pixels);
        ReleaseDC(NULL, dc);
        DeleteObject(parts.hbmColor);
        DeleteObject(parts.hbmMask);
    }
    DestroyIcon(icon);
}

/* `to` with a part of `from`, 0 to 1, for each of the three colors. */
static uint32_t mix(uint32_t to, uint32_t from, float part) {
    uint32_t out = 0;
    for (int at = 0; at < 24; at += 8) {
        float a = (float)(to >> at & 255), b = (float)(from >> at & 255);
        out |= (uint32_t)(a + (b - a) * part) << at;
    }
    return out;
}

/* The icon comes out of the dark, and light runs over it until the page is there. */
static void window_paint(void) {
    PAINTSTRUCT paint;
    HDC dc = BeginPaint(window.handle, &paint);
    RECT area;
    GetClientRect(window.handle, &area);
    HBRUSH brush = CreateSolidBrush(window.color);
    int size = MulDiv(128, (int)window_dpi(window.handle), 96), x = (area.right - size) / 2, y = (area.bottom - size) / 2;
    if (window.icon_size != size) load_icon(size);
    uint32_t *pixels = NULL;
    HDC memory = CreateCompatibleDC(dc);
    HBITMAP bitmap = window.icon && !window.shown ? picture(dc, size, size, &pixels) : NULL;
    if (bitmap && pixels) {
        uint32_t ground = (uint32_t)GetRValue(window.color) << 16 | (uint32_t)GetGValue(window.color) << 8 | GetBValue(window.color);
        DWORD age = GetTickCount() - window.started;
        float seen = age < 400 ? (float)age / 400 : 1, light = (float)(age % 1400) / 1400 * 3 - 0.5f;
        for (int i = 0; i < size * size; i++) {
            uint32_t p = window.icon[i];
            float across = (float)(i % size + i / size) / (float)size - light;
            if (across < 0) across = -across;
            float shine = across < 0.35f ? (0.35f - across) * (0.1f + (float)(p >> 16 & 255) / 255) : 0;
            pixels[i] = mix(ground, mix(p, 0xffffff, shine), (float)(p >> 24) / 255 * seen);
        }
        HGDIOBJ old = SelectObject(memory, bitmap);
        ExcludeClipRect(dc, x, y, x + size, y + size);
        FillRect(dc, &area, brush);
        SelectClipRgn(dc, NULL);
        BitBlt(dc, x, y, size, size, memory, 0, 0, SRCCOPY);
        SelectObject(memory, old);
    } else {
        FillRect(dc, &area, brush);
    }
    if (bitmap) DeleteObject(bitmap);
    DeleteDC(memory);
    DeleteObject(brush);
    EndPaint(window.handle, &paint);
}

static LRESULT CALLBACK window_message(HWND handle, UINT message, WPARAM w, LPARAM l) {
    switch (message) {
    case WM_SIZE:
        window_bounds();
        /* fall through */
    case WM_TIMER:
        InvalidateRect(handle, NULL, FALSE);
        return 0;
    case WM_ERASEBKGND:
        return 1;
    case WM_PAINT:
        window_paint();
        return 0;
    case WM_MOVE:
        if (window.controller) COM((com *), window.controller, CONTROLLER_MOVED)(window.controller);
        break;
    case WM_SETFOCUS:
        if (window.controller && window.shown) COM((com *, int), window.controller, CONTROLLER_MOVE_FOCUS)(window.controller, 0);
        return 0;
    case 0x02E0: { /* WM_DPICHANGED: moved to another screen. */
        RECT *to = (RECT *)l;
        SetWindowPos(handle, NULL, to->left, to->top, to->right - to->left, to->bottom - to->top, SWP_NOZORDER | SWP_NOACTIVATE);
        return 0;
    }
    case WM_DESTROY:
        window.handle = NULL;
        if (window.controller) COM((com *), window.controller, CONTROLLER_CLOSE)(window.controller);
        window.controller = window.view = NULL;
        PostQuitMessage(0);
        return 0;
    }
    return DefWindowProcW(handle, message, w, l);
}

/* A title bar in the color of the page, where Windows can do that. */
static void window_colors(void) {
    HMODULE dwm = LoadLibraryW(L"dwmapi.dll");
    HRESULT (WINAPI *set)(HWND, DWORD, const void *, DWORD) = dwm ? (HRESULT(WINAPI *)(HWND, DWORD, const void *, DWORD))(void *)GetProcAddress(dwm, "DwmSetWindowAttribute") : NULL;
    if (!set) return;
    BOOL dark = GetRValue(window.color) * 3 + GetGValue(window.color) * 6 + GetBValue(window.color) < 1280;
    set(window.handle, 20, &dark, sizeof dark);
    set(window.handle, 35, &window.color, sizeof window.color);
}

static DWORD WINAPI window_thread(void *unused) {
    (void)unused;
    CoInitializeEx(NULL, COINIT_APARTMENTTHREADED);
    /* Sharp on every screen. Older systems do not have it. */
    HMODULE user = GetModuleHandleW(L"user32.dll");
    void *(WINAPI *sharp)(intptr_t) = (void *(WINAPI *)(intptr_t))(void *)GetProcAddress(user, "SetThreadDpiAwarenessContext");
    if (sharp && !sharp(-4)) sharp(-3);
    HINSTANCE me = GetModuleHandleW(NULL);
    WNDCLASSEXW look = {.cbSize = sizeof look, .lpfnWndProc = window_message, .hInstance = me, .lpszClassName = L"QoreWindow", .hCursor = LoadCursorW(NULL, (const wchar_t *)IDC_ARROW)};
    look.hIcon = LoadIconW(me, MAKEINTRESOURCEW(1));
    look.hIconSm = LoadImageW(me, MAKEINTRESOURCEW(1), IMAGE_ICON, GetSystemMetrics(SM_CXSMICON), GetSystemMetrics(SM_CYSMICON), 0);
    RegisterClassExW(&look);
    /* In the middle of the screen where the person is, and never larger. */
    POINT mouse = {0, 0};
    GetCursorPos(&mouse);
    HMONITOR monitor = MonitorFromPoint(mouse, MONITOR_DEFAULTTOPRIMARY);
    MONITORINFO screen = {.cbSize = sizeof screen};
    GetMonitorInfoW(monitor, &screen);
    window.handle = CreateWindowExW(0, L"QoreWindow", window.title, WS_OVERLAPPEDWINDOW, screen.rcWork.left, screen.rcWork.top, 400, 300, NULL, NULL, me, NULL);
    HMODULE client = NULL;
    if (window.handle) {
        int dpi = (int)window_dpi(window.handle), room = screen.rcWork.right - screen.rcWork.left, tall = screen.rcWork.bottom - screen.rcWork.top;
        int width = MulDiv(window.width, dpi, 96), height = MulDiv(window.height, dpi, 96);
        bool full = width >= room || height >= tall;
        if (width > room * 9 / 10) width = room * 9 / 10;
        if (height > tall * 9 / 10) height = tall * 9 / 10;
        SetWindowPos(window.handle, NULL, screen.rcWork.left + (room - width) / 2, screen.rcWork.top + (tall - height) / 2, width, height, SWP_NOZORDER);
        window_colors();
        window.started = GetTickCount();
        ShowWindow(window.handle, full ? SW_SHOWMAXIMIZED : SW_SHOWNORMAL);
        SetForegroundWindow(window.handle);
        UpdateWindow(window.handle);
        SetTimer(window.handle, 1, 16, NULL);
        client = LoadLibraryW(window.library);
    }
    /* What the official loader calls. It is the same in every version so far. */
    typedef HRESULT(STDMETHODCALLTYPE * make_environment)(bool, int, const wchar_t *, void *, listener *);
    make_environment make = client ? (make_environment)(void *)GetProcAddress(client, "CreateWebViewEnvironmentWithOptionsInternal") : NULL;
    if (window.handle && (!make || FAILED(make(true, 0, window.data, NULL, &listeners[ON_ENVIRONMENT])))) window_failed();
    MSG message;
    while (GetMessageW(&message, NULL, 0, 0) > 0) {
        TranslateMessage(&message);
        DispatchMessageW(&message);
    }
    InterlockedExchange(&window.open, 0);
    SetEvent(window.ready);
    return 0;
}

/* Where WebView2 is, or NULL. Installed for everybody, or only for this person. */
static wchar_t *find_webview(void) {
#if defined(__aarch64__) || defined(_M_ARM64)
    const wchar_t *kind = L"arm64";
#elif defined(__x86_64__) || defined(_M_X64)
    const wchar_t *kind = L"x64";
#else
    const wchar_t *kind = L"x86";
#endif
    HKEY places[] = {HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER};
    for (int i = 0; i < 2; i++) {
        HKEY key;
        if (RegOpenKeyExW(places[i], L"SOFTWARE\\Microsoft\\EdgeUpdate\\ClientState\\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}", 0, KEY_READ | KEY_WOW64_32KEY, &key)) continue;
        wchar_t folder[1024] = {0}, path[1200];
        DWORD size = sizeof folder - sizeof *folder, type = 0;
        LSTATUS got = RegQueryValueExW(key, L"EBWebView", NULL, &type, (BYTE *)folder, &size);
        RegCloseKey(key);
        if (got || type != REG_SZ || !*folder) continue;
        swprintf(path, 1200, L"%ls\\EBWebView\\%ls\\EmbeddedBrowserWebView.dll", folder, kind);
        if (GetFileAttributesW(path) != INVALID_FILE_ATTRIBUTES) return must(_wcsdup(path));
    }
    return NULL;
}

/* A folder for what pages store: %LOCALAPPDATA%\<name of the program>\Window. */
static wchar_t *window_data(void) {
    wchar_t base[700] = {0}, program[700] = {0}, out[1500];
    if (!GetEnvironmentVariableW(L"LOCALAPPDATA", base, 700)) GetTempPathW(700, base);
    GetModuleFileNameW(NULL, program, 699);
    wchar_t *name = wcsrchr(program, L'\\');
    name = name ? name + 1 : program;
    wchar_t *dot = wcsrchr(name, L'.');
    if (dot) *dot = 0;
    swprintf(out, 1500, L"%ls\\%ls", base, name);
    CreateDirectoryW(out, NULL);
    swprintf(out, 1500, L"%ls\\%ls\\Window", base, name);
    return must(_wcsdup(out));
}

static wchar_t *wide_view(view v, AT) {
    char *plain = path_string(v, at);
    wchar_t *out = wide(plain);
    free(plain);
    return out;
}

int64_t qore_window_open(STR(title), STR(address), int64_t width, int64_t height, STR(color), AT) {
    if (InterlockedCompareExchange(&window.open, 1, 0)) return 0; /* One at a time. */
    wchar_t *library = find_webview();
    if (!library) {
        InterlockedExchange(&window.open, 0);
        return 0;
    }
    free(window.title), free(window.address), free(window.data), free(window.library);
    window.library = library;
    window.title = wide_view(VIEW(title), at);
    window.address = wide_view(VIEW(address), at);
    window.data = window_data();
    window.width = width < 200 ? 200 : width > 10000 ? 10000 : (int)width;
    window.height = height < 150 ? 150 : height > 10000 ? 10000 : (int)height;
    view c = VIEW(color);
    unsigned rgb = 0xffffff;
    if (c.n == 7 && c.p[0] == '#') {
        char digits[7] = {0};
        memcpy(digits, c.p + 1, 6);
        rgb = (unsigned)strtoul(digits, NULL, 16);
    }
    window.color = RGB(rgb >> 16 & 255, rgb >> 8 & 255, rgb & 255);
    window.works = window.shown = false;
    if (!window.ready) window.ready = CreateEventW(NULL, TRUE, FALSE, NULL);
    ResetEvent(window.ready);
    HANDLE thread = CreateThread(NULL, 0, window_thread, NULL, 0, NULL);
    if (!thread) {
        InterlockedExchange(&window.open, 0);
        return 0;
    }
    CloseHandle(thread);
    WaitForSingleObject(window.ready, 30000);
    if (!window.works && window.open && window.handle) PostMessageW(window.handle, WM_CLOSE, 0, 0);
    return window.works;
}

int64_t qore_window_is_open(AT) {
    (void)at;
    return window.open && window.works;
}
#else
int64_t qore_window_open(STR(title), STR(address), int64_t width, int64_t height, STR(color), AT) {
    (void)title, (void)title_is_text, (void)address, (void)address_is_text, (void)width, (void)height, (void)color, (void)color_is_text, (void)at;
    return 0;
}

int64_t qore_window_is_open(AT) {
    (void)at;
    return 0;
}
#endif
