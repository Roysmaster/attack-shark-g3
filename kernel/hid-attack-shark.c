// SPDX-License-Identifier: GPL-2.0 OR MIT
/*
 * HID driver for the Attack Shark G3 and mice sharing its 2.4 GHz receiver.
 *
 * Pointer, button and wheel input is standard HID and is left to the HID core.
 * This driver adds what the generic driver cannot provide: the battery, which
 * the mouse reports through a vendor-specific input report. It is exposed as a
 * power_supply so that UPower and desktop environments display it.
 *
 * Configuration (DPI, lighting, buttons, ...) stays in userspace: g3ctl uses
 * hidraw, which remains available while this driver is bound.
 *
 * Battery report, sent about every two seconds while the mouse is awake:
 *
 *	03 MM 40 SS LL
 *
 *	MM  model: 0x0e (G3), 0x55 (X11 family), 0x10 (X3 family)
 *	SS  state: 1 on battery, 2 full, 3 charging
 *	LL  level: percent, or tenths (0-10) when MM is 0x10
 */

#include <linux/hid.h>
#include <linux/module.h>
#include <linux/power_supply.h>
#include <linux/string.h>
#include <linux/workqueue.h>

#define USB_VENDOR_ID_ATTACK_SHARK		0x1d57
#define USB_DEVICE_ID_ATTACK_SHARK_RECEIVER	0xfa60
#define USB_DEVICE_ID_ATTACK_SHARK_X3_WIRED	0xfa61
#define USB_DEVICE_ID_ATTACK_SHARK_X11_WIRED	0xfa55

#define ATTACK_SHARK_REPORT_EVENT	0x03
#define ATTACK_SHARK_REPORT_EVENT_SIZE	5
#define ATTACK_SHARK_EVENT_BATTERY	0x40

#define ATTACK_SHARK_FEATURE_DPI	0x04
#define ATTACK_SHARK_FEATURE_SELECTOR	0xa0

#define ATTACK_SHARK_MODEL_G3		0x0e
#define ATTACK_SHARK_MODEL_X3		0x10
#define ATTACK_SHARK_MODEL_X11		0x55

struct attack_shark {
	struct hid_device *hdev;
	struct work_struct battery_work;
	struct power_supply *battery;
	struct power_supply_desc battery_desc;
	char battery_name[32];
	int capacity;
	int status;
};

static const enum power_supply_property attack_shark_battery_props[] = {
	POWER_SUPPLY_PROP_STATUS,
	POWER_SUPPLY_PROP_PRESENT,
	POWER_SUPPLY_PROP_CAPACITY,
	POWER_SUPPLY_PROP_SCOPE,
	POWER_SUPPLY_PROP_MODEL_NAME,
	POWER_SUPPLY_PROP_MANUFACTURER,
};

static int attack_shark_battery_get_property(struct power_supply *psy,
					     enum power_supply_property psp,
					     union power_supply_propval *val)
{
	struct attack_shark *shark = power_supply_get_drvdata(psy);

	switch (psp) {
	case POWER_SUPPLY_PROP_STATUS:
		val->intval = READ_ONCE(shark->status);
		return 0;
	case POWER_SUPPLY_PROP_PRESENT:
		val->intval = 1;
		return 0;
	case POWER_SUPPLY_PROP_CAPACITY:
		val->intval = READ_ONCE(shark->capacity);
		return 0;
	case POWER_SUPPLY_PROP_SCOPE:
		val->intval = POWER_SUPPLY_SCOPE_DEVICE;
		return 0;
	case POWER_SUPPLY_PROP_MODEL_NAME:
		val->strval = shark->hdev->name;
		return 0;
	case POWER_SUPPLY_PROP_MANUFACTURER:
		val->strval = "Attack Shark";
		return 0;
	default:
		return -EINVAL;
	}
}

/*
 * Registering a power supply sleeps, and reports arrive in atomic context.
 * Deferring registration to the first report also means that userspace never
 * sees a made-up level for a receiver whose mouse is switched off.
 */
static void attack_shark_battery_work(struct work_struct *work)
{
	struct attack_shark *shark =
		container_of(work, struct attack_shark, battery_work);
	struct power_supply_config config = { .drv_data = shark };
	struct power_supply *battery;

	if (shark->battery) {
		power_supply_changed(shark->battery);
		return;
	}

	battery = devm_power_supply_register(&shark->hdev->dev,
					     &shark->battery_desc, &config);
	if (IS_ERR(battery)) {
		hid_err(shark->hdev, "cannot register battery: %ld\n",
			PTR_ERR(battery));
		return;
	}

	power_supply_powers(battery, &shark->hdev->dev);
	WRITE_ONCE(shark->battery, battery);
}

static bool attack_shark_parse_battery(const u8 *data, int size,
				       int *capacity, int *status)
{
	int level;

	if (size < ATTACK_SHARK_REPORT_EVENT_SIZE ||
	    data[0] != ATTACK_SHARK_REPORT_EVENT ||
	    data[2] != ATTACK_SHARK_EVENT_BATTERY)
		return false;

	level = data[4];
	switch (data[1]) {
	case ATTACK_SHARK_MODEL_X3:
		level *= 10;
		break;
	case ATTACK_SHARK_MODEL_G3:
	case ATTACK_SHARK_MODEL_X11:
		break;
	default:
		return false;
	}
	if (level > 100)
		return false;

	switch (data[3]) {
	case 1:
		*status = POWER_SUPPLY_STATUS_DISCHARGING;
		break;
	case 2:
		*status = POWER_SUPPLY_STATUS_FULL;
		break;
	case 3:
		*status = POWER_SUPPLY_STATUS_CHARGING;
		break;
	default:
		/* Match g3ctl: a G3 with an unknown state has no valid reading. */
		if (data[1] == ATTACK_SHARK_MODEL_G3)
			return false;
		*status = POWER_SUPPLY_STATUS_UNKNOWN;
		break;
	}
	*capacity = level;
	return true;
}

static int attack_shark_raw_event(struct hid_device *hdev,
				  struct hid_report *report, u8 *data, int size)
{
	struct attack_shark *shark = hid_get_drvdata(hdev);
	int capacity, status;

	if (!shark || report->type != HID_INPUT_REPORT ||
	    !attack_shark_parse_battery(data, size, &capacity, &status))
		return 0;

	/* Retry failed registration even if the next reading is identical. */
	if (capacity != shark->capacity || status != shark->status ||
	    !READ_ONCE(shark->battery)) {
		WRITE_ONCE(shark->capacity, capacity);
		WRITE_ONCE(shark->status, status);
		schedule_work(&shark->battery_work);
	}

	/* Let hidraw readers such as g3ctl see the report too. */
	return 0;
}

/* Only one of the USB interfaces carries the vendor collection. */
static bool attack_shark_is_vendor_interface(struct hid_device *hdev)
{
	struct hid_report_enum *features =
		&hdev->report_enum[HID_FEATURE_REPORT];

	return features->report_id_hash[ATTACK_SHARK_FEATURE_DPI] &&
	       features->report_id_hash[ATTACK_SHARK_FEATURE_SELECTOR];
}

static int attack_shark_probe(struct hid_device *hdev,
			      const struct hid_device_id *id)
{
	struct attack_shark *shark;
	int ret;

	ret = hid_parse(hdev);
	if (ret)
		return ret;

	if (!attack_shark_is_vendor_interface(hdev))
		return hid_hw_start(hdev, HID_CONNECT_DEFAULT);

	shark = devm_kzalloc(&hdev->dev, sizeof(*shark), GFP_KERNEL);
	if (!shark)
		return -ENOMEM;

	/*
	 * The receiver calls itself "LXDDZ 2.4G Wireless Device", and desktops
	 * show this interface's name next to the battery. Leave the pointer
	 * interface alone: desktops store pointer settings under its name.
	 */
	strscpy(hdev->name, "Attack Shark Mouse", sizeof(hdev->name));

	shark->hdev = hdev;
	shark->capacity = -1;
	shark->status = POWER_SUPPLY_STATUS_UNKNOWN;
	INIT_WORK(&shark->battery_work, attack_shark_battery_work);

	snprintf(shark->battery_name, sizeof(shark->battery_name),
		 "attack_shark_battery_%u", hdev->id);
	shark->battery_desc.name = shark->battery_name;
	shark->battery_desc.type = POWER_SUPPLY_TYPE_BATTERY;
	shark->battery_desc.properties = attack_shark_battery_props;
	shark->battery_desc.num_properties =
		ARRAY_SIZE(attack_shark_battery_props);
	shark->battery_desc.get_property = attack_shark_battery_get_property;

	hid_set_drvdata(hdev, shark);

	ret = hid_hw_start(hdev, HID_CONNECT_DEFAULT);
	if (ret)
		return ret;

	/* Keep reports flowing even when nothing has the device open. */
	ret = hid_hw_open(hdev);
	if (ret) {
		hid_err(hdev, "cannot open device: %d\n", ret);
		hid_hw_stop(hdev);
		return ret;
	}

	return 0;
}

static void attack_shark_remove(struct hid_device *hdev)
{
	struct attack_shark *shark = hid_get_drvdata(hdev);

	if (shark)
		hid_hw_close(hdev);
	hid_hw_stop(hdev);
	/* No reports can arrive now, so the work cannot be queued again. */
	if (shark)
		cancel_work_sync(&shark->battery_work);
}

static const struct hid_device_id attack_shark_devices[] = {
	{ HID_USB_DEVICE(USB_VENDOR_ID_ATTACK_SHARK,
			 USB_DEVICE_ID_ATTACK_SHARK_RECEIVER) },
	{ HID_USB_DEVICE(USB_VENDOR_ID_ATTACK_SHARK,
			 USB_DEVICE_ID_ATTACK_SHARK_X3_WIRED) },
	{ HID_USB_DEVICE(USB_VENDOR_ID_ATTACK_SHARK,
			 USB_DEVICE_ID_ATTACK_SHARK_X11_WIRED) },
	{ }
};
MODULE_DEVICE_TABLE(hid, attack_shark_devices);

static struct hid_driver attack_shark_driver = {
	.name = "attack-shark",
	.id_table = attack_shark_devices,
	.probe = attack_shark_probe,
	.remove = attack_shark_remove,
	.raw_event = attack_shark_raw_event,
};
module_hid_driver(attack_shark_driver);

MODULE_AUTHOR("Attack Shark G3 Linux driver contributors");
MODULE_DESCRIPTION("HID driver for Attack Shark G3 family mice");
MODULE_LICENSE("Dual MIT/GPL");
