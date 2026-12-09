package dev.mobra.connekt

/** Android USB methods. AUTO accepts either, with working ADB preferred. */
enum class UsbMode { AUTO, ADB, AOA }

/**
 * AOA accessory identity strings advertised during USB accessory negotiation.
 *
 * Apps customizing [manufacturer] or [model] should also override
 * `res/xml/connekt_usb_accessory.xml` with matching `<usb-accessory>` attributes
 * for USB plug-in auto-launch.
 */
data class UsbAccessoryIdentity @JvmOverloads constructor(
    val manufacturer: String = "Connekt",
    val model: String = "Connekt Hub",
) {
    init {
        require(listOf(manufacturer, model).all { it.isNotBlank() && '\u0000' !in it && it.toByteArray().size <= 255 }) {
            "USB accessory labels must be 1-255 UTF-8 bytes without NUL"
        }
    }
}

/** Android USB mode and optional AOA accessory identity. */
data class UsbConfig @JvmOverloads constructor(
    val mode: UsbMode = UsbMode.AUTO,
    val accessory: UsbAccessoryIdentity = UsbAccessoryIdentity(),
)
