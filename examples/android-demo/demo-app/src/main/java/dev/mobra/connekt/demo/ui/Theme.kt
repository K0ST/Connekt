package dev.mobra.connekt.demo.ui

import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.ReadOnlyComposable
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.Font
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.sp
import dev.mobra.connekt.demo.R

/*
 * Connekt design tokens. Mirrors docs/design-system.md; keep both in sync.
 */

private object Palette {
    val G0 = Color(0xFFFFFFFF)
    val G25 = Color(0xFFFAFAFB)
    val G50 = Color(0xFFF4F4F6)
    val G100 = Color(0xFFECECEF)
    val G200 = Color(0xFFDEDEE3)
    val G300 = Color(0xFFC4C4CC)
    val G400 = Color(0xFF9A9AA5)
    val G500 = Color(0xFF6E6E79)
    val G600 = Color(0xFF52525C)
    val G700 = Color(0xFF3A3A42)
    val G800 = Color(0xFF27272D)
    val G850 = Color(0xFF1D1D22)
    val G900 = Color(0xFF161619)
    val G950 = Color(0xFF0E0E10)

    val Ember400 = Color(0xFFFF7A45)
    val Ember500 = Color(0xFFFF5A1F)
    val Ember700 = Color(0xFFC2410C)
    val EmberInk = Color(0xFF1A0B04)
}

@Immutable
data class ConnektColors(
    val bg: Color,
    val surface: Color,
    val surface2: Color,
    val surface3: Color,
    val borderSubtle: Color,
    val border: Color,
    val borderStrong: Color,
    val text1: Color,
    val text2: Color,
    val text3: Color,
    val accent: Color,
    val accentText: Color,
    val accentSubtle: Color,
    val onAccent: Color,
    val success: Color,
    val successBg: Color,
    val warning: Color,
    val warningBg: Color,
    val danger: Color,
    val dangerBg: Color,
    val info: Color,
    val infoBg: Color,
    val isDark: Boolean,
)

val DarkColors = ConnektColors(
    bg = Palette.G950,
    surface = Palette.G900,
    surface2 = Palette.G850,
    surface3 = Palette.G800,
    borderSubtle = Color(0xFF202025),
    border = Palette.G800,
    borderStrong = Palette.G700,
    text1 = Palette.G50,
    text2 = Palette.G400,
    text3 = Palette.G500,
    accent = Palette.Ember500,
    accentText = Palette.Ember400,
    accentSubtle = Palette.Ember500.copy(alpha = 0.14f),
    onAccent = Palette.EmberInk,
    success = Color(0xFF4ADE80),
    successBg = Color(0xFF22C55E).copy(alpha = 0.12f),
    warning = Color(0xFFFACC15),
    warningBg = Color(0xFFEAB308).copy(alpha = 0.12f),
    danger = Color(0xFFF87171),
    dangerBg = Color(0xFFEF4444).copy(alpha = 0.12f),
    info = Color(0xFF60A5FA),
    infoBg = Color(0xFF3B82F6).copy(alpha = 0.12f),
    isDark = true,
)

val LightColors = ConnektColors(
    bg = Palette.G25,
    surface = Palette.G0,
    surface2 = Palette.G50,
    surface3 = Palette.G100,
    borderSubtle = Palette.G100,
    border = Palette.G200,
    borderStrong = Palette.G300,
    text1 = Palette.G950,
    text2 = Palette.G600,
    text3 = Color(0xFF82828E),
    accent = Palette.Ember500,
    accentText = Palette.Ember700,
    accentSubtle = Palette.Ember500.copy(alpha = 0.09f),
    onAccent = Palette.G0,
    success = Color(0xFF15803D),
    successBg = Color(0xFF22C55E).copy(alpha = 0.10f),
    warning = Color(0xFFA16207),
    warningBg = Color(0xFFEAB308).copy(alpha = 0.12f),
    danger = Color(0xFFDC2626),
    dangerBg = Color(0xFFEF4444).copy(alpha = 0.10f),
    info = Color(0xFF2563EB),
    infoBg = Color(0xFF3B82F6).copy(alpha = 0.10f),
    isDark = false,
)

val LocalConnektColors = staticCompositionLocalOf { DarkColors }

object ConnektTheme {
    val colors: ConnektColors
        @Composable
        @ReadOnlyComposable
        get() = LocalConnektColors.current
}

val Inter = FontFamily(
    Font(R.font.inter_regular, FontWeight.Normal),
    Font(R.font.inter_medium, FontWeight.Medium),
    Font(R.font.inter_semibold, FontWeight.SemiBold),
)

val JetBrainsMono = FontFamily(
    Font(R.font.jetbrains_mono_regular, FontWeight.Normal),
    Font(R.font.jetbrains_mono_medium, FontWeight.Medium),
    Font(R.font.jetbrains_mono_semibold, FontWeight.SemiBold),
)

val SpaceGrotesk = FontFamily(
    Font(R.font.space_grotesk_semibold, FontWeight.SemiBold),
)

val Oxanium = FontFamily(
    Font(R.font.oxanium_semibold, FontWeight.SemiBold),
)

/** Type scale (see docs/design-system.md section 3). */
object ConnektType {
    val display = TextStyle(fontFamily = SpaceGrotesk, fontWeight = FontWeight.SemiBold, fontSize = 34.sp, lineHeight = 38.sp, letterSpacing = (-0.6).sp)
    val title = TextStyle(fontFamily = SpaceGrotesk, fontWeight = FontWeight.SemiBold, fontSize = 24.sp, lineHeight = 30.sp, letterSpacing = (-0.4).sp)
    val metric = TextStyle(fontFamily = SpaceGrotesk, fontWeight = FontWeight.SemiBold, fontSize = 22.sp, lineHeight = 28.sp, letterSpacing = (-0.3).sp)
    val heading = TextStyle(fontFamily = Inter, fontWeight = FontWeight.SemiBold, fontSize = 15.5.sp, lineHeight = 20.sp, letterSpacing = (-0.15).sp)
    val body = TextStyle(fontFamily = Inter, fontWeight = FontWeight.Normal, fontSize = 14.sp, lineHeight = 20.sp)
    val bodySm = TextStyle(fontFamily = Inter, fontWeight = FontWeight.Normal, fontSize = 13.sp, lineHeight = 18.sp)
    val desc = TextStyle(fontFamily = Inter, fontWeight = FontWeight.Normal, fontSize = 11.5.sp, lineHeight = 16.sp)
    val label = TextStyle(fontFamily = Inter, fontWeight = FontWeight.Medium, fontSize = 13.sp, lineHeight = 18.sp)
    val caption = TextStyle(fontFamily = Inter, fontWeight = FontWeight.Medium, fontSize = 12.sp, lineHeight = 16.sp)
    val overline = TextStyle(fontFamily = Inter, fontWeight = FontWeight.SemiBold, fontSize = 11.sp, lineHeight = 14.sp, letterSpacing = 0.66.sp)
    val mono = TextStyle(fontFamily = JetBrainsMono, fontWeight = FontWeight.Normal, fontSize = 13.sp, lineHeight = 19.sp)
    val monoSm = TextStyle(fontFamily = JetBrainsMono, fontWeight = FontWeight.Normal, fontSize = 12.sp, lineHeight = 16.sp)
    val monoXs = TextStyle(fontFamily = JetBrainsMono, fontWeight = FontWeight.Normal, fontSize = 11.sp, lineHeight = 14.sp)
    val tag = TextStyle(fontFamily = JetBrainsMono, fontWeight = FontWeight.Medium, fontSize = 10.5.sp, lineHeight = 12.sp, letterSpacing = 0.2.sp)
    val nav = TextStyle(fontFamily = Inter, fontWeight = FontWeight.Medium, fontSize = 11.sp, lineHeight = 14.sp)
}

@Composable
fun ConnektDemoTheme(
    darkTheme: Boolean,
    content: @Composable () -> Unit,
) {
    val c = if (darkTheme) DarkColors else LightColors
    val scheme = if (darkTheme) {
        darkColorScheme(
            primary = c.accent, onPrimary = c.onAccent,
            background = c.bg, onBackground = c.text1,
            surface = c.surface, onSurface = c.text1,
            surfaceVariant = c.surface2, onSurfaceVariant = c.text2,
            outline = c.borderStrong, outlineVariant = c.border,
            inverseSurface = c.text1, inverseOnSurface = c.bg,
            error = c.danger,
        )
    } else {
        lightColorScheme(
            primary = c.accent, onPrimary = c.onAccent,
            background = c.bg, onBackground = c.text1,
            surface = c.surface, onSurface = c.text1,
            surfaceVariant = c.surface2, onSurfaceVariant = c.text2,
            outline = c.borderStrong, outlineVariant = c.border,
            inverseSurface = c.text1, inverseOnSurface = c.bg,
            error = c.danger,
        )
    }
    CompositionLocalProvider(LocalConnektColors provides c) {
        MaterialTheme(colorScheme = scheme, content = content)
    }
}
