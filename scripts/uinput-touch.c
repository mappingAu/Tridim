/*
 * Test-only uinput touchscreen injector.
 *
 * Build: cc -O2 scripts/uinput-touch.c -o /tmp/uinput-touch
 * Use:   /tmp/uinput-touch [x y]   (x/y in 0..32767, default centre)
 *
 * Needs write access to /dev/uinput. The vendor/product/name below match the
 * physical "wch.cn TouchScreen" used for the host KDE validation, so KWin
 * reuses that device's OutputUuid mapping (HDMI-A-1). Change them (and the
 * mapping in ~/.config/kcminputrc, or match another known touchscreen) when
 * testing a different setup. A single tap is emitted, then the device is
 * destroyed; it is not a general input daemon.
 */
#include <linux/uinput.h>
#include <linux/input-event-codes.h>
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#include <sys/ioctl.h>

static int fd;
static void emit(int type, int code, int value) {
    struct input_event ev; memset(&ev, 0, sizeof(ev));
    ev.type = type; ev.code = code; ev.value = value;
    if (write(fd, &ev, sizeof(ev)) != sizeof(ev)) { perror("write"); exit(1); }
}
static void syn(void) { emit(EV_SYN, SYN_REPORT, 0); usleep(15000); }
static void abs_emit(int code, int v) { emit(EV_ABS, code, v); }

int main(int argc, char **argv) {
    int x = argc > 1 ? atoi(argv[1]) : 16384;
    int y = argc > 2 ? atoi(argv[2]) : 16384;
    fd = open("/dev/uinput", O_WRONLY | O_NONBLOCK);
    if (fd < 0) { perror("/dev/uinput"); return 1; }
    ioctl(fd, UI_SET_EVBIT, EV_KEY);
    ioctl(fd, UI_SET_EVBIT, EV_ABS);
    ioctl(fd, UI_SET_EVBIT, EV_SYN);
    ioctl(fd, UI_SET_KEYBIT, BTN_TOUCH);
    ioctl(fd, UI_SET_PROPBIT, INPUT_PROP_DIRECT);
    int axes[][3] = {
        {ABS_MT_SLOT, 0, 9},
        {ABS_MT_TRACKING_ID, 0, 65535},
        {ABS_MT_POSITION_X, 0, 32767},
        {ABS_MT_POSITION_Y, 0, 32767},
    };
    for (unsigned i = 0; i < sizeof(axes)/sizeof(axes[0]); i++) {
        ioctl(fd, UI_SET_ABSBIT, axes[i][0]);
        struct uinput_abs_setup a; memset(&a, 0, sizeof(a));
        a.code = axes[i][0];
        a.absinfo.minimum = axes[i][1];
        a.absinfo.maximum = axes[i][2];
        if (ioctl(fd, UI_ABS_SETUP, &a) < 0) { perror("UI_ABS_SETUP"); return 1; }
    }
    struct uinput_setup setup; memset(&setup, 0, sizeof(setup));
    setup.id.bustype = BUS_USB;
    setup.id.vendor = 0x27c0;
    setup.id.product = 0x0859;
    snprintf(setup.name, sizeof(setup.name), "wch.cn TouchScreen");
    if (ioctl(fd, UI_DEV_SETUP, &setup) < 0 || ioctl(fd, UI_DEV_CREATE) < 0) { perror("create"); return 1; }
    usleep(3000000);
    abs_emit(ABS_MT_SLOT, 0);
    abs_emit(ABS_MT_TRACKING_ID, 1);
    abs_emit(ABS_MT_POSITION_X, x);
    abs_emit(ABS_MT_POSITION_Y, y);
    emit(EV_KEY, BTN_TOUCH, 1);
    syn();
    usleep(150000);
    abs_emit(ABS_MT_TRACKING_ID, -1);
    emit(EV_KEY, BTN_TOUCH, 0);
    syn();
    usleep(150000);
    ioctl(fd, UI_DEV_DESTROY);
    close(fd);
    return 0;
}
