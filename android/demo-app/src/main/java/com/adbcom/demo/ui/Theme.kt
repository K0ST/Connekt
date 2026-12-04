package com.adbcom.demo.ui

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.Typography
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.Font
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.adbcom.demo.R

val InterFontFamily = FontFamily(
    Font(R.font.inter_regular, FontWeight.Normal),
    Font(R.font.inter_medium, FontWeight.Medium),
    Font(R.font.inter_semibold, FontWeight.SemiBold),
)

val JetBrainsMonoFamily = FontFamily(
    Font(R.font.jetbrains_mono_regular, FontWeight.Normal),
    Font(R.font.jetbrains_mono_medium, FontWeight.Medium),
    Font(R.font.jetbrains_mono_semibold, FontWeight.SemiBold),
)

data class StudioPalette(
    val bg: Color,
    val surface: Color,
    val surfaceSubtle: Color,
    val border: Color,
    val borderStrong: Color,
    val textPrimary: Color,
    val textSecondary: Color,
    val textMuted: Color,
    val accentFill: Color,
    val accentOnFill: Color,
    val ok: Color,
    val warn: Color,
    val err: Color,
    val isDark: Boolean,
)

private val DarkPalette = StudioPalette(
    bg = Color(0xFF09090B),
    surface = Color(0xFF0E0E11),
    surfaceSubtle = Color(0xFF151519),
    border = Color(0xFF222228),
    borderStrong = Color(0xFF34343D),
    textPrimary = Color(0xFFFAFAFA),
    textSecondary = Color(0xFFA1A1AA),
    textMuted = Color(0xFF63636E),
    accentFill = Color(0xFFFAFAFA),
    accentOnFill = Color(0xFF09090B),
    ok = Color(0xFF34D399),
    warn = Color(0xFFFBBF24),
    err = Color(0xFFF87171),
    isDark = true,
)

private val LightPalette = StudioPalette(
    bg = Color(0xFFFFFFFF),
    surface = Color(0xFFFAFAFB),
    surfaceSubtle = Color(0xFFF3F3F5),
    border = Color(0xFFE4E4E7),
    borderStrong = Color(0xFFC8C8D0),
    textPrimary = Color(0xFF09090B),
    textSecondary = Color(0xFF52525B),
    textMuted = Color(0xFF8A8A96),
    accentFill = Color(0xFF09090B),
    accentOnFill = Color(0xFFFAFAFA),
    ok = Color(0xFF059669),
    warn = Color(0xFFD97706),
    err = Color(0xFFDC2626),
    isDark = false,
)

val LocalStudioPalette = staticCompositionLocalOf { DarkPalette }

private val StudioTypography = Typography(
    headlineSmall = TextStyle(
        fontFamily = InterFontFamily,
        fontWeight = FontWeight.SemiBold,
        fontSize = 24.sp,
        lineHeight = 30.sp,
        letterSpacing = (-0.5).sp,
    ),
    titleMedium = TextStyle(
        fontFamily = InterFontFamily,
        fontWeight = FontWeight.SemiBold,
        fontSize = 15.sp,
        lineHeight = 20.sp,
        letterSpacing = (-0.2).sp,
    ),
    titleSmall = TextStyle(
        fontFamily = InterFontFamily,
        fontWeight = FontWeight.Medium,
        fontSize = 13.5.sp,
        lineHeight = 18.sp,
        letterSpacing = (-0.1).sp,
    ),
    bodyMedium = TextStyle(
        fontFamily = InterFontFamily,
        fontWeight = FontWeight.Normal,
        fontSize = 13.5.sp,
        lineHeight = 19.sp,
    ),
    bodySmall = TextStyle(
        fontFamily = InterFontFamily,
        fontWeight = FontWeight.Normal,
        fontSize = 12.sp,
        lineHeight = 17.sp,
    ),
    labelMedium = TextStyle(
        fontFamily = InterFontFamily,
        fontWeight = FontWeight.Medium,
        fontSize = 12.sp,
        lineHeight = 16.sp,
    ),
    labelSmall = TextStyle(
        fontFamily = InterFontFamily,
        fontWeight = FontWeight.Medium,
        fontSize = 10.5.sp,
        lineHeight = 14.sp,
        letterSpacing = 0.6.sp,
    ),
)

@Composable
fun AdbcomDemoTheme(
    darkTheme: Boolean,
    content: @Composable () -> Unit,
) {
    val palette = if (darkTheme) DarkPalette else LightPalette
    val colorScheme = if (darkTheme) {
        darkColorScheme(
            primary = palette.accentFill,
            onPrimary = palette.accentOnFill,
            secondary = palette.textSecondary,
            onSecondary = palette.bg,
            background = palette.bg,
            onBackground = palette.textPrimary,
            surface = palette.surface,
            onSurface = palette.textPrimary,
            surfaceVariant = palette.surfaceSubtle,
            onSurfaceVariant = palette.textSecondary,
            outline = palette.borderStrong,
            outlineVariant = palette.border,
        )
    } else {
        lightColorScheme(
            primary = palette.accentFill,
            onPrimary = palette.accentOnFill,
            secondary = palette.textSecondary,
            onSecondary = palette.bg,
            background = palette.bg,
            onBackground = palette.textPrimary,
            surface = palette.surface,
            onSurface = palette.textPrimary,
            surfaceVariant = palette.surfaceSubtle,
            onSurfaceVariant = palette.textSecondary,
            outline = palette.borderStrong,
            outlineVariant = palette.border,
        )
    }

    CompositionLocalProvider(LocalStudioPalette provides palette) {
        MaterialTheme(
            colorScheme = colorScheme,
            typography = StudioTypography,
            content = content,
        )
    }
}

@Composable
fun HairlineDivider(modifier: Modifier = Modifier) {
    val p = LocalStudioPalette.current
    HorizontalDivider(modifier = modifier, thickness = 0.5.dp, color = p.border)
}

@Composable
fun SectionEyebrow(
    text: String,
    trailing: (@Composable () -> Unit)? = null,
) {
    val p = LocalStudioPalette.current
    Row(
        modifier = Modifier.fillMaxWidth(),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.SpaceBetween,
    ) {
        Text(
            text = text.uppercase(),
            style = MaterialTheme.typography.labelSmall,
            color = p.textMuted,
        )
        if (trailing != null) trailing()
    }
}

@Composable
fun LiveDotLabel(
    label: String,
    dotColor: Color,
    textColor: Color = LocalStudioPalette.current.textSecondary,
) {
    Row(verticalAlignment = Alignment.CenterVertically) {
        Box(
            modifier = Modifier
                .size(6.dp)
                .clip(CircleShape)
                .background(dotColor),
        )
        Spacer(Modifier.width(6.dp))
        Text(
            text = label,
            fontFamily = JetBrainsMonoFamily,
            fontSize = 11.5.sp,
            fontWeight = FontWeight.Medium,
            color = textColor,
        )
    }
}

@Composable
fun MinimalTag(
    text: String,
    emphasized: Boolean = false,
    tint: Color? = null,
) {
    val p = LocalStudioPalette.current
    val fg = tint ?: if (emphasized) p.textPrimary else p.textSecondary
    val borderColor = tint?.copy(alpha = 0.35f) ?: if (emphasized) p.borderStrong else p.border
    val bg = tint?.copy(alpha = 0.08f) ?: if (emphasized) p.surfaceSubtle else Color.Transparent
    Surface(
        shape = RoundedCornerShape(4.dp),
        color = bg,
        border = BorderStroke(0.75.dp, borderColor),
    ) {
        Text(
            text = text.uppercase(),
            modifier = Modifier.padding(horizontal = 6.dp, vertical = 2.dp),
            fontFamily = JetBrainsMonoFamily,
            fontSize = 10.sp,
            fontWeight = if (emphasized) FontWeight.SemiBold else FontWeight.Medium,
            color = fg,
        )
    }
}

@Composable
fun MinimalChoicePill(
    label: String,
    selected: Boolean,
    mono: Boolean = false,
    onClick: () -> Unit,
) {
    val p = LocalStudioPalette.current
    val bg = if (selected) p.accentFill else Color.Transparent
    val fg = if (selected) p.accentOnFill else p.textSecondary
    val borderColor = if (selected) p.accentFill else p.border
    Box(
        modifier = Modifier
            .clip(RoundedCornerShape(6.dp))
            .background(bg)
            .border(0.75.dp, borderColor, RoundedCornerShape(6.dp))
            .clickable(onClick = onClick)
            .padding(horizontal = 11.dp, vertical = 6.dp),
        contentAlignment = Alignment.Center,
    ) {
        Text(
            text = label,
            fontFamily = if (mono) JetBrainsMonoFamily else InterFontFamily,
            fontSize = 12.sp,
            fontWeight = if (selected) FontWeight.Medium else FontWeight.Normal,
            color = fg,
        )
    }
}

@Composable
fun MinimalSegmentedBar(
    options: List<String>,
    selectedIndex: Int,
    mono: Boolean = false,
    onSelect: (Int) -> Unit,
    modifier: Modifier = Modifier,
) {
    val p = LocalStudioPalette.current
    Row(
        modifier = modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(8.dp))
            .background(p.surfaceSubtle)
            .border(0.75.dp, p.border, RoundedCornerShape(8.dp))
            .padding(3.dp),
        horizontalArrangement = Arrangement.spacedBy(2.dp),
    ) {
        options.forEachIndexed { idx, label ->
            val selected = idx == selectedIndex
            Box(
                modifier = Modifier
                    .weight(1f)
                    .height(30.dp)
                    .clip(RoundedCornerShape(5.dp))
                    .background(if (selected) p.bg else Color.Transparent)
                    .then(
                        if (selected) {
                            Modifier.border(0.5.dp, p.borderStrong, RoundedCornerShape(5.dp))
                        } else {
                            Modifier
                        },
                    )
                    .clickable { onSelect(idx) },
                contentAlignment = Alignment.Center,
            ) {
                Text(
                    text = label,
                    fontFamily = if (mono) JetBrainsMonoFamily else InterFontFamily,
                    fontSize = 11.5.sp,
                    fontWeight = if (selected) FontWeight.Medium else FontWeight.Normal,
                    color = if (selected) p.textPrimary else p.textSecondary,
                )
            }
        }
    }
}

@Composable
fun StudioButton(
    label: String,
    primary: Boolean = false,
    enabled: Boolean = true,
    mono: Boolean = false,
    danger: Boolean = false,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val p = LocalStudioPalette.current
    val alpha = if (enabled) 1f else 0.38f
    val bg = when {
        primary -> p.accentFill.copy(alpha = alpha)
        danger -> p.err.copy(alpha = 0.10f * alpha)
        else -> Color.Transparent
    }
    val fg = when {
        primary -> p.accentOnFill
        danger -> p.err.copy(alpha = alpha)
        else -> p.textPrimary.copy(alpha = alpha)
    }
    val borderColor = when {
        primary -> Color.Transparent
        danger -> p.err.copy(alpha = 0.35f * alpha)
        else -> p.borderStrong.copy(alpha = alpha)
    }

    Box(
        modifier = modifier
            .height(38.dp)
            .clip(RoundedCornerShape(7.dp))
            .background(bg)
            .border(0.75.dp, borderColor, RoundedCornerShape(7.dp))
            .clickable(enabled = enabled, onClick = onClick)
            .padding(horizontal = 14.dp),
        contentAlignment = Alignment.Center,
    ) {
        Text(
            text = label,
            fontFamily = if (mono) JetBrainsMonoFamily else InterFontFamily,
            fontSize = 12.5.sp,
            fontWeight = FontWeight.Medium,
            color = fg,
        )
    }
}

@Composable
fun StatColumn(
    label: String,
    value: String,
    valueColor: Color = LocalStudioPalette.current.textPrimary,
    modifier: Modifier = Modifier,
) {
    val p = LocalStudioPalette.current
    Column(
        modifier = modifier,
        verticalArrangement = Arrangement.spacedBy(3.dp),
    ) {
        Text(
            text = label.uppercase(),
            style = MaterialTheme.typography.labelSmall,
            color = p.textMuted,
        )
        Text(
            text = value,
            fontFamily = JetBrainsMonoFamily,
            fontSize = 18.sp,
            fontWeight = FontWeight.Medium,
            letterSpacing = (-0.4).sp,
            color = valueColor,
        )
    }
}
