"""Exercise the installed wheel using its bundled Hub. Run with an empty PATH."""

import sys
import tempfile
import connekt_hub
from connekt_hub import AndroidUsbConfig, PairingConfig, Payload, Target, ConnektHub

expected_ver = sys.argv[1]
assert connekt_hub.__version__ == expected_ver, f"unexpected __version__: {connekt_hub.__version__}"
assert Target.PC == "pc" and Target.ALL == "*"
assert Payload.of("ok").text == "ok"

with tempfile.TemporaryDirectory() as profiles, ConnektHub.create(transports=["lan"], pairing=PairingConfig(dir=profiles)) as hub:
    channel = hub.channel("files")
    assert callable(channel.send_file_to) and channel.broadcast_file("never-opened", meta={"purpose": "test"}) == []
    channel.on_file(lambda file: file.reject()).cancel()
    health = hub.health()
    assert health["status"] == "ok"
    assert "web_ui" not in health
    assert health["version"] == expected_ver
    assert health["transports"]["lan_ws"]["paired_enabled"]
    assert hub.list_paired_clients() == []
    assert hub.forget_client("absent/package-check") is False

with tempfile.TemporaryDirectory() as profiles, ConnektHub.create(
    transports=["lan"], pairing=PairingConfig(mode="optional", dir=profiles)
) as hub:
    paths = hub.health()["transports"]
    assert not paths["adb"]["enabled"] and not paths["usbmux"]["enabled"]
    assert paths["lan_ws"]["enabled"] and not paths["aoa"]["enabled"]
    assert paths["lan_ws"]["listen"].startswith("0.0.0.0:")
with ConnektHub.create(transports=["usb"], android_usb=AndroidUsbConfig(mode="aoa")) as hub:
    paths = hub.health()["transports"]
    assert paths["aoa"]["enabled"] and paths["usbmux"]["enabled"]
    assert not paths["adb"]["enabled"] and not paths["lan_ws"]["enabled"]
print("OK: Installed Python wheel passed clean venv, connection policy and real Hub checks.")
