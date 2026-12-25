// SPDX-License-Identifier: GPL-2.0 OR MIT
/*
 * Emulates a G3 receiver through /dev/uhid and checks what hid-attack-shark
 * exports. Needs root, the uhid module and hid-attack-shark loaded.
 */
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <linux/input.h>
#include <linux/uhid.h>
#include <poll.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

#define PSY "/sys/class/power_supply"

/* Report descriptor captured from interface 2 of a real G3 receiver. */
static const char descriptor[] =
	"05010980a101850105011981298315002501950375018106950175058101c0050c0901"
	"a1018502150026800319002a8003751095018100c0050a0900a101850319a029a01500"
	"2500750895048102c0050b0900a1018504190129019537b102850519022902950eb102"
	"8506190329039508b1028507190429049507b102850819052905953ab1028509190629"
	"06953fb102850a190729079507b102850b190829089507b102850c190929099509b102"
	"8510190a290a9507b10285a0190b290b9507b1028522190c290c953fb102c0";

static int failures;

static void emit(int fd, const struct uhid_event *ev)
{
	if (write(fd, ev, sizeof(*ev)) != sizeof(*ev)) {
		perror("uhid write");
		exit(1);
	}
}

/*
 * Reads kernel events until @type arrives, or until things go quiet. Draining
 * matters: the kernel drops events once a uhid queue is full.
 */
static void drain(int fd, unsigned int type, int timeout_ms)
{
	struct pollfd pfd = { .fd = fd, .events = POLLIN };
	struct uhid_event ev;

	while (poll(&pfd, 1, timeout_ms) > 0) {
		memset(&ev, 0, sizeof(ev));
		if (read(fd, &ev, sizeof(ev)) <= 0)
			return;
		if (ev.type == type)
			return;
	}
}

static void create(int fd, unsigned int product)
{
	struct uhid_event ev = { .type = UHID_CREATE2 };
	size_t i, len = strlen(descriptor) / 2;

	strcpy((char *)ev.u.create2.name, "Emulated G3");
	for (i = 0; i < len; i++)
		sscanf(descriptor + i * 2, "%2hhx", &ev.u.create2.rd_data[i]);
	ev.u.create2.rd_size = len;
	ev.u.create2.bus = BUS_USB;
	ev.u.create2.vendor = 0x1d57;
	ev.u.create2.product = product;
	emit(fd, &ev);
	/* The driver opens the device as the last step of its probe. */
	drain(fd, UHID_OPEN, 2000);
	usleep(10000);
}

static void report(int fd, const unsigned char *data, size_t size)
{
	struct uhid_event ev = { .type = UHID_INPUT2 };

	ev.u.input2.size = size;
	memcpy(ev.u.input2.data, data, size);
	emit(fd, &ev);
	usleep(100000);
}

/* Finds our battery; returns 0 when there is none. */
static int battery(char *name, size_t size)
{
	DIR *dir = opendir(PSY);
	struct dirent *e;
	int found = 0;

	while (dir && (e = readdir(dir)))
		if (!strncmp(e->d_name, "attack_shark_battery_", 21)) {
			snprintf(name, size, "%s", e->d_name);
			found = 1;
		}
	if (dir)
		closedir(dir);
	return found;
}

static void check(int ok, const char *what)
{
	printf("%s - %s\n", ok ? "ok" : "not ok", what);
	failures += !ok;
}

static void expect(const char *attr, const char *want, const char *what)
{
	char name[256], path[600], got[64] = "";
	int fd;
	ssize_t n;

	if (battery(name, sizeof(name))) {
		snprintf(path, sizeof(path), PSY "/%s/%s", name, attr);
		fd = open(path, O_RDONLY);
		n = fd < 0 ? 0 : read(fd, got, sizeof(got) - 1);
		got[n > 0 ? n : 0] = 0;
		got[strcspn(got, "\n")] = 0;
		if (fd >= 0)
			close(fd);
	}
	check(!strcmp(got, want), what);
	if (strcmp(got, want))
		printf("#   %s: expected \"%s\", got \"%s\"\n", attr, want, got);
}

#define SEND(fd, ...) do {						\
	const unsigned char r[] = { __VA_ARGS__ };			\
	report(fd, r, sizeof(r));					\
} while (0)

int main(void)
{
	struct uhid_event destroy = { .type = UHID_DESTROY };
	char name[256];
	int i, fd = open("/dev/uhid", O_RDWR | O_NONBLOCK);

	if (fd < 0) {
		perror("/dev/uhid");
		return 4;
	}
	if (battery(name, sizeof(name))) {
		fprintf(stderr, "unplug the real mouse before running this\n");
		return 4;
	}

	create(fd, 0xfa60);
	check(!battery(name, sizeof(name)), "no battery before the first report");
	SEND(fd, 0x03, 0x0e, 0x10, 0x02, 0x00);
	check(!battery(name, sizeof(name)), "DPI event is not a battery report");
	SEND(fd, 0x03, 0x0e, 0x40, 0x01, 0xff);
	check(!battery(name, sizeof(name)), "out-of-range level is rejected");
	SEND(fd, 0x03, 0x0e, 0x40);
	check(!battery(name, sizeof(name)), "truncated report is rejected");
	SEND(fd, 0x03, 0x0e, 0x40, 0x00, 0x00);
	check(!battery(name, sizeof(name)), "invalid G3 state is rejected");

	SEND(fd, 0x03, 0x0e, 0x40, 0x01, 0x26);
	expect("capacity", "38", "G3 level");
	expect("status", "Discharging", "on battery");
	expect("scope", "Device", "device scope");
	expect("model_name", "Attack Shark Mouse", "readable model name");
	SEND(fd, 0x03, 0x0e, 0x40, 0x03, 0x27);
	expect("capacity", "39", "level update");
	expect("status", "Charging", "charging");
	SEND(fd, 0x03, 0x0e, 0x40, 0x02, 0x64);
	expect("capacity", "100", "full level");
	expect("status", "Full", "full");
	SEND(fd, 0x03, 0x0e, 0x40, 0x04, 0x01);
	expect("capacity", "100", "invalid G3 state cannot replace a good reading");
	SEND(fd, 0x03, 0x10, 0x40, 0x01, 0x07);
	expect("capacity", "70", "X3 level is in tenths");
	SEND(fd, 0x03, 0x55, 0x40, 0x09, 0x32);
	expect("capacity", "50", "X11 level");
	expect("status", "Unknown", "unknown state");

	emit(fd, &destroy);
	usleep(300000);
	check(!battery(name, sizeof(name)), "battery removed with the device");

	/* Unplug while registration may still be pending. */
	for (i = 0; i < 50; i++) {
		struct uhid_event ev = { .type = UHID_INPUT2 };
		const unsigned char r[] = { 0x03, 0x0e, 0x40, 0x01, 1 + i };

		create(fd, 0xfa61);
		ev.u.input2.size = sizeof(r);
		memcpy(ev.u.input2.data, r, sizeof(r));
		emit(fd, &ev);
		usleep(i * 20);
		emit(fd, &destroy);
		drain(fd, UHID_STOP, 2000);
	}
	usleep(300000);
	check(!battery(name, sizeof(name)), "no battery left after replug race");

	printf("# %d failure(s)\n", failures);
	return failures != 0;
}
