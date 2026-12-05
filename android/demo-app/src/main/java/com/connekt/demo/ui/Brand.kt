package com.connekt.demo.ui

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.BlendMode
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.CompositingStrategy
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.clipPath
import androidx.compose.ui.graphics.drawscope.rotate
import androidx.compose.ui.graphics.drawscope.withTransform
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.em
import kotlin.math.sqrt

/** Product name used by the wordmark. Change here (and re-run tools/brand/build_brand.py) to rename. */
const val BRAND_NAME = "Connekt"

// Mark geometry (V2 Duotone Link) in the 64x64 design grid; identical to tools/brand/build_brand.py.
private const val LOOP_X = 10f
private const val LOOP_Y = 22f
private const val LOOP_W = 44f
private const val LOOP_H = 20f
private const val STROKE = 4.8f
private const val HALO = STROKE + 2 * 2.6f
private val EMBER_LOOP = Color(0xFFFF5A1F)
private val MARK_EXTENT = (LOOP_W / 2f - LOOP_H / 2f) / sqrt(2f) + LOOP_H / 2f + STROKE / 2f

private fun DrawScope.loop(color: Color, angle: Float, width: Float, blend: BlendMode = BlendMode.SrcOver) {
    rotate(angle, pivot = Offset(32f, 32f)) {
        drawRoundRect(
            color = color,
            topLeft = Offset(LOOP_X, LOOP_Y),
            size = Size(LOOP_W, LOOP_H),
            cornerRadius = CornerRadius(LOOP_H / 2f, LOOP_H / 2f),
            style = Stroke(width = width),
            blendMode = blend,
        )
    }
}

/**
 * The Connekt mark: two interlocking loops with an alternating over/under weave.
 * Gaps are punched with [BlendMode.Clear] so the mark works on any background.
 */
@Composable
fun ConnektMark(size: Dp, color: Color, modifier: Modifier = Modifier) {
    val vbow = remember {
        Path().apply {
            moveTo(0f, 0f); lineTo(64f, 0f); lineTo(32f, 32f); close()
            moveTo(0f, 64f); lineTo(64f, 64f); lineTo(32f, 32f); close()
        }
    }
    val hbow = remember {
        Path().apply {
            moveTo(0f, 0f); lineTo(0f, 64f); lineTo(32f, 32f); close()
            moveTo(64f, 0f); lineTo(64f, 64f); lineTo(32f, 32f); close()
        }
    }
    Canvas(
        modifier = modifier
            .size(size)
            .graphicsLayer(compositingStrategy = CompositingStrategy.Offscreen),
    ) {
        val scale = this.size.minDimension / (2f * MARK_EXTENT)
        withTransform({
            translate(left = center.x - 32f * scale, top = center.y - 32f * scale)
            scale(scale, scale, pivot = Offset.Zero)
        }) {
            loop(color, 45f, STROKE)
            clipPath(vbow) { loop(color, -45f, HALO, BlendMode.Clear) }
            loop(EMBER_LOOP, -45f, STROKE)
            clipPath(hbow) {
                loop(color, 45f, HALO, BlendMode.Clear)
                loop(color, 45f, STROKE)
            }
        }
    }
}

/** Horizontal logo lockup: mark + Space Grotesk wordmark, proportions match docs/assets/brand. */
@Composable
fun ConnektLogo(
    markSize: Dp = 20.dp,
    color: Color = ConnektTheme.colors.text1,
    modifier: Modifier = Modifier,
) {
    val fontSize = with(LocalDensity.current) { (markSize * 0.84f).toSp() }
    Row(modifier = modifier, verticalAlignment = Alignment.CenterVertically) {
        ConnektMark(size = markSize, color = color)
        Spacer(Modifier.width(markSize * 0.32f))
        Text(
            text = BRAND_NAME,
            color = color,
            fontFamily = SpaceGrotesk,
            fontWeight = FontWeight.SemiBold,
            fontSize = fontSize,
            lineHeight = fontSize,
            letterSpacing = (-0.01).em,
            maxLines = 1,
        )
    }
}
