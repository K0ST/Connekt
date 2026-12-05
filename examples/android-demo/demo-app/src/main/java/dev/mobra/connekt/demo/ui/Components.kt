package dev.mobra.connekt.demo.ui

import androidx.annotation.DrawableRes
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.Switch
import androidx.compose.material3.SwitchDefaults
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import dev.mobra.connekt.demo.R

/* Reusable UI kit implementing docs/design-system.md. */

enum class Tone { Neutral, Success, Warning, Danger, Info }

private val CardShape = RoundedCornerShape(16.dp)
private val ControlShape = RoundedCornerShape(10.dp)
private val ChipShape = RoundedCornerShape(8.dp)
private val TagShape = RoundedCornerShape(4.dp)

/** Text color for a status tone (status colors only ever communicate state). */
@Composable
fun toneColor(tone: Tone): Color {
    val c = ConnektTheme.colors
    return when (tone) {
        Tone.Neutral -> c.text2
        Tone.Success -> c.success
        Tone.Warning -> c.warning
        Tone.Danger -> c.danger
        Tone.Info -> c.info
    }
}

@Composable
fun LcIcon(
    @DrawableRes id: Int,
    tint: Color,
    size: Dp = 18.dp,
    contentDescription: String? = null,
    modifier: Modifier = Modifier,
) {
    Icon(
        painter = painterResource(id),
        contentDescription = contentDescription,
        tint = tint,
        modifier = modifier.size(size),
    )
}

/** Non-interactive label. Fixed 18dp height so it never outgrows adjacent text. */
@Composable
fun Tag(text: String, tone: Tone = Tone.Neutral, modifier: Modifier = Modifier) {
    val c = ConnektTheme.colors
    val bg = when (tone) {
        Tone.Neutral -> c.surface2
        Tone.Success -> c.successBg
        Tone.Warning -> c.warningBg
        Tone.Danger -> c.dangerBg
        Tone.Info -> c.infoBg
    }
    val borderColor = if (tone == Tone.Neutral) c.border else Color.Transparent
    Box(
        modifier = modifier
            .height(18.dp)
            .clip(TagShape)
            .background(bg)
            .border(1.dp, borderColor, TagShape)
            .padding(horizontal = 6.dp),
        contentAlignment = Alignment.Center,
    ) {
        Text(text = text.uppercase(), style = ConnektType.tag, color = toneColor(tone), maxLines = 1)
    }
}

@Composable
fun StatusDot(color: Color, size: Dp = 8.dp, pulse: Boolean = false) {
    val alpha = if (pulse) {
        val t = rememberInfiniteTransition(label = "pulse")
        t.animateFloat(
            initialValue = 1f,
            targetValue = 0.35f,
            animationSpec = infiniteRepeatable(tween(800), RepeatMode.Reverse),
            label = "pulseAlpha",
        ).value
    } else {
        1f
    }
    Box(
        Modifier
            .size(size)
            .alpha(alpha)
            .clip(CircleShape)
            .background(color),
    )
}

@Composable
fun Overline(text: String, modifier: Modifier = Modifier, color: Color = ConnektTheme.colors.text3) {
    Text(text = text.uppercase(), style = ConnektType.overline, color = color, modifier = modifier)
}

@Composable
fun Divider(modifier: Modifier = Modifier) {
    HorizontalDivider(modifier = modifier, thickness = 1.dp, color = ConnektTheme.colors.borderSubtle)
}

@Composable
fun AppCard(
    modifier: Modifier = Modifier,
    contentPadding: PaddingValues = PaddingValues(16.dp),
    content: @Composable ColumnScope.() -> Unit,
) {
    val c = ConnektTheme.colors
    Column(
        modifier = modifier
            .fillMaxWidth()
            .clip(CardShape)
            .background(c.surface)
            .border(1.dp, c.border, CardShape)
            .padding(contentPadding),
        content = content,
    )
}

@Composable
fun CardHeader(
    title: String,
    subtitle: String? = null,
    trailing: (@Composable () -> Unit)? = null,
) {
    val c = ConnektTheme.colors
    Row(modifier = Modifier.fillMaxWidth(), verticalAlignment = Alignment.Top) {
        Column(modifier = Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
            Text(text = title, style = ConnektType.heading, color = c.text1)
            if (subtitle != null) {
                Text(text = subtitle, style = ConnektType.desc, color = c.text3)
            }
        }
        if (trailing != null) {
            Box(modifier = Modifier.padding(start = 12.dp, top = 1.dp)) { trailing() }
        }
    }
}

/** Interactive selector for entities (targets). Selected state uses the accent per design rules. */
@Composable
fun Chip(
    label: String,
    selected: Boolean,
    onClick: () -> Unit,
    mono: Boolean = false,
    small: Boolean = false,
    @DrawableRes icon: Int? = null,
) {
    val c = ConnektTheme.colors
    val fg = if (selected) c.accentText else c.text2
    Row(
        modifier = Modifier
            .height(if (small) 26.dp else 30.dp)
            .clip(ChipShape)
            .background(if (selected) c.accentSubtle else Color.Transparent)
            .border(1.dp, if (selected) Color.Transparent else c.border, ChipShape)
            .clickable(onClick = onClick)
            .padding(horizontal = if (small) 8.dp else 11.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        if (icon != null) LcIcon(icon, tint = fg, size = 14.dp)
        Text(
            text = label,
            style = if (mono) ConnektType.monoSm else ConnektType.label.copy(fontSize = if (small) 12.sp else 13.sp),
            color = fg,
            maxLines = 1,
        )
    }
}

/** Neutral single-select control for settings (size, mode, rate, filter). */
@Composable
fun Segmented(
    options: List<String>,
    selectedIndex: Int,
    onSelect: (Int) -> Unit,
    modifier: Modifier = Modifier,
    mono: Boolean = false,
) {
    val c = ConnektTheme.colors
    val thumb = RoundedCornerShape(7.dp)
    Row(
        modifier = modifier
            .fillMaxWidth()
            .height(34.dp)
            .clip(RoundedCornerShape(9.dp))
            .background(c.surface2)
            .border(1.dp, c.border, RoundedCornerShape(9.dp))
            .padding(2.dp),
        horizontalArrangement = Arrangement.spacedBy(2.dp),
    ) {
        options.forEachIndexed { index, label ->
            val selected = index == selectedIndex
            Box(
                modifier = Modifier
                    .weight(1f)
                    .fillMaxHeight()
                    .clip(thumb)
                    .background(if (selected) (if (c.isDark) c.surface3 else c.surface) else Color.Transparent)
                    .then(if (selected && !c.isDark) Modifier.border(1.dp, c.border, thumb) else Modifier)
                    .clickable { onSelect(index) },
                contentAlignment = Alignment.Center,
            ) {
                Text(
                    text = label,
                    style = if (mono) ConnektType.monoSm else ConnektType.label.copy(fontSize = 12.5.sp),
                    fontWeight = if (selected) FontWeight.Medium else FontWeight.Normal,
                    color = if (selected) c.text1 else c.text2,
                    maxLines = 1,
                )
            }
        }
    }
}

enum class ButtonSize(val height: Dp) { Md(36.dp), Lg(44.dp) }

/** The single primary action of a screen (accent fill, ink text). */
@Composable
fun PrimaryButton(
    text: String,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
    @DrawableRes icon: Int? = null,
    size: ButtonSize = ButtonSize.Lg,
    mono: Boolean = false,
) {
    val c = ConnektTheme.colors
    val bg = if (enabled) c.accent else c.surface3
    val fg = if (enabled) c.onAccent else c.text3
    Row(
        modifier = modifier
            .height(size.height)
            .clip(ControlShape)
            .background(bg)
            .clickable(enabled = enabled, onClick = onClick)
            .padding(horizontal = 16.dp),
        horizontalArrangement = Arrangement.spacedBy(8.dp, Alignment.CenterHorizontally),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        if (icon != null) LcIcon(icon, tint = fg, size = 18.dp)
        Text(
            text = text,
            style = (if (mono) ConnektType.mono else ConnektType.label).copy(
                fontWeight = FontWeight.SemiBold,
                fontSize = if (size == ButtonSize.Lg) 14.sp else 13.sp,
            ),
            color = fg,
            maxLines = 1,
        )
    }
}

@Composable
fun SecondaryButton(
    text: String,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
    @DrawableRes icon: Int? = null,
    size: ButtonSize = ButtonSize.Md,
    mono: Boolean = false,
    danger: Boolean = false,
) {
    val c = ConnektTheme.colors
    val fg = if (danger) c.danger else c.text1
    Row(
        modifier = modifier
            .alpha(if (enabled) 1f else 0.4f)
            .height(size.height)
            .clip(ControlShape)
            .background(c.surface)
            .border(1.dp, c.border, ControlShape)
            .clickable(enabled = enabled, onClick = onClick)
            .padding(horizontal = 14.dp),
        horizontalArrangement = Arrangement.spacedBy(7.dp, Alignment.CenterHorizontally),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        if (icon != null) LcIcon(icon, tint = fg, size = 16.dp)
        Text(
            text = text,
            style = if (mono) ConnektType.monoSm.copy(fontSize = 12.5.sp) else ConnektType.label,
            color = fg,
            maxLines = 1,
        )
    }
}

/** Tertiary text-only action (Clear, Reset). */
@Composable
fun TextAction(text: String, onClick: () -> Unit, color: Color = ConnektTheme.colors.text2) {
    Text(
        text = text,
        style = ConnektType.label,
        color = color,
        modifier = Modifier
            .clip(RoundedCornerShape(6.dp))
            .clickable(onClick = onClick)
            .padding(horizontal = 8.dp, vertical = 6.dp),
    )
}

@Composable
fun IconAction(
    @DrawableRes icon: Int,
    contentDescription: String,
    onClick: () -> Unit,
    tint: Color = ConnektTheme.colors.text2,
    size: Dp = 18.dp,
) {
    Box(
        modifier = Modifier
            .size(40.dp)
            .clip(CircleShape)
            .clickable(onClick = onClick),
        contentAlignment = Alignment.Center,
    ) {
        LcIcon(icon, tint = tint, size = size, contentDescription = contentDescription)
    }
}

@Composable
fun InputField(
    value: String,
    onValueChange: (String) -> Unit,
    placeholder: String,
    modifier: Modifier = Modifier,
    mono: Boolean = true,
    singleLine: Boolean = true,
    minLines: Int = 1,
) {
    val c = ConnektTheme.colors
    var focused by remember { mutableStateOf(false) }
    val style = (if (mono) ConnektType.mono else ConnektType.body).copy(color = c.text1)
    Box(
        modifier = modifier
            .fillMaxWidth()
            .clip(ControlShape)
            .background(c.surface2)
            .border(1.dp, if (focused) c.accent else c.border, ControlShape)
            .padding(horizontal = 12.dp, vertical = 10.dp),
    ) {
        BasicTextField(
            value = value,
            onValueChange = onValueChange,
            singleLine = singleLine,
            minLines = minLines,
            textStyle = style,
            cursorBrush = SolidColor(c.accent),
            modifier = Modifier
                .fillMaxWidth()
                .onFocusChanged { focused = it.isFocused },
            decorationBox = { inner ->
                if (value.isEmpty()) Text(text = placeholder, style = style, color = c.text3)
                inner()
            },
        )
    }
}

@Composable
fun FieldLabel(text: String, trailing: (@Composable () -> Unit)? = null) {
    val c = ConnektTheme.colors
    Row(
        modifier = Modifier.fillMaxWidth(),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.SpaceBetween,
    ) {
        Text(text = text, style = ConnektType.caption, color = c.text2)
        if (trailing != null) trailing()
    }
}

@Composable
fun SwitchRow(
    title: String,
    description: String,
    checked: Boolean,
    onCheckedChange: (Boolean) -> Unit,
    monoTitle: Boolean = false,
) {
    val c = ConnektTheme.colors
    Row(
        modifier = Modifier.fillMaxWidth(),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Column(modifier = Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
            Text(
                text = title,
                style = if (monoTitle) ConnektType.mono.copy(fontWeight = FontWeight.Medium) else ConnektType.heading,
                color = c.text1,
            )
            Text(text = description, style = ConnektType.desc, color = c.text3)
        }
        Switch(
            checked = checked,
            onCheckedChange = onCheckedChange,
            modifier = Modifier.padding(start = 12.dp),
            colors = SwitchDefaults.colors(
                checkedThumbColor = Color.White,
                checkedTrackColor = c.accent,
                checkedBorderColor = c.accent,
                uncheckedThumbColor = c.text3,
                uncheckedTrackColor = c.surface2,
                uncheckedBorderColor = c.borderStrong,
            ),
        )
    }
}

/** Secondary statistic: small overline label above a monospace value. */
@Composable
fun Stat(label: String, value: String, modifier: Modifier = Modifier, valueColor: Color = ConnektTheme.colors.text1) {
    Column(modifier = modifier, verticalArrangement = Arrangement.spacedBy(3.dp)) {
        Overline(label)
        Text(
            text = value,
            style = ConnektType.mono.copy(fontWeight = FontWeight.Medium),
            color = valueColor,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
    }
}

/** Leading icon tile used in list rows. */
@Composable
fun IconTile(@DrawableRes icon: Int, tint: Color = ConnektTheme.colors.text2, size: Dp = 36.dp) {
    val c = ConnektTheme.colors
    Box(
        modifier = Modifier
            .size(size)
            .clip(RoundedCornerShape(10.dp))
            .background(c.surface2),
        contentAlignment = Alignment.Center,
    ) {
        LcIcon(icon, tint = tint, size = 18.dp)
    }
}

object Icons {
    val Usb = R.drawable.ic_lc_usb
    val Wifi = R.drawable.ic_lc_wifi
    val Smartphone = R.drawable.ic_lc_smartphone
    val Radio = R.drawable.ic_lc_radio
    val Copy = R.drawable.ic_lc_copy
    val Check = R.drawable.ic_lc_check
    val Sun = R.drawable.ic_lc_sun
    val Moon = R.drawable.ic_lc_moon
    val ChevronRight = R.drawable.ic_lc_chevron_right
    val Trash = R.drawable.ic_lc_trash_2
    val Play = R.drawable.ic_lc_play
    val Stop = R.drawable.ic_lc_square
    val Zap = R.drawable.ic_lc_zap
    val In = R.drawable.ic_lc_arrow_down_left
    val Out = R.drawable.ic_lc_arrow_up_right
    val Alert = R.drawable.ic_lc_circle_alert
    val Terminal = R.drawable.ic_lc_terminal
    val Cable = R.drawable.ic_lc_cable
    val Braces = R.drawable.ic_lc_braces
    val Gauge = R.drawable.ic_lc_gauge
    val Logs = R.drawable.ic_lc_scroll_text
    val Send = R.drawable.ic_lc_send
    val Link = R.drawable.ic_lc_link
    val Unlink = R.drawable.ic_lc_unlink
    val Activity = R.drawable.ic_lc_activity
    val Monitor = R.drawable.ic_lc_monitor
    val Network = R.drawable.ic_lc_network
    val Code = R.drawable.ic_lc_code_xml
    val ArrowLeftRight = R.drawable.ic_lc_arrow_left_right
    val Apps = R.drawable.ic_lc_layout_grid
    val QrCode = R.drawable.ic_lc_qr_code
    val PlatformIos = R.drawable.ic_platform_ios
    val PlatformAndroid = R.drawable.ic_platform_android
    val PlatformWeb = R.drawable.ic_platform_web
}

fun platformLabel(platform: String): String = when (platform.trim().lowercase()) {
    "ios", "iphone", "ipad", "apple" -> "iOS"
    "android" -> "Android"
    "web", "browser", "h5" -> "Web"
    "pc", "desktop", "hub", "macos", "windows", "linux" -> "PC"
    else -> "Device"
}

fun platformIcon(platform: String): Int = when (platform.trim().lowercase()) {
    "ios", "iphone", "ipad", "apple" -> Icons.PlatformIos
    "android" -> Icons.PlatformAndroid
    "web", "browser", "h5" -> Icons.PlatformWeb
    "pc", "desktop", "hub", "macos", "windows", "linux" -> Icons.Monitor
    else -> Icons.Smartphone
}

fun formatPlatformDevice(platform: String, device: String): String {
    val label = platformLabel(platform)
    val clean = device.trim()
    return if (clean.isEmpty() || clean.equals(label, ignoreCase = true)) {
        label
    } else {
        "$label \u00B7 $clean"
    }
}

fun transportLabel(wire: String): String = when (wire) {
    "adb", "usbmux" -> "USB"
    "lan" -> "LAN"
    "relay" -> "Relay"
    else -> wire.uppercase()
}

fun transportIcon(wire: String): Int = when (wire) {
    "adb", "usbmux" -> Icons.Usb
    "lan" -> Icons.Wifi
    else -> Icons.Link
}
