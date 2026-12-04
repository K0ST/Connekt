package com.adbcom.demo.ui

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.layout.size
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.rotate
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.graphics.vector.path
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp

/**
 * Custom minimalist 1.75dp-stroke geometric icon set crafted specifically for adbcom.
 */
object DemoIcons {
    val Overview: ImageVector by lazy {
        ImageVector.Builder("Overview", 24.dp, 24.dp, 24f, 24f).apply {
            val stroke = StrokeCap.Round
            val join = StrokeJoin.Round
            val brush = SolidColor(Color.Black)
            path(stroke = brush, strokeLineWidth = 1.75f, strokeLineCap = stroke, strokeLineJoin = join) {
                // Top-left rounded box
                moveTo(4f, 5.5f); curveTo(4f, 4.67f, 4.67f, 4f, 5.5f, 4f)
                lineTo(9.5f, 4f); curveTo(10.33f, 4f, 11f, 4.67f, 11f, 5.5f)
                lineTo(11f, 9.5f); curveTo(11f, 10.33f, 10.33f, 11f, 9.5f, 11f)
                lineTo(5.5f, 11f); curveTo(4.67f, 11f, 4f, 10.33f, 4f, 9.5f); close()
                // Top-right rounded box
                moveTo(13f, 5.5f); curveTo(13f, 4.67f, 13.67f, 4f, 14.5f, 4f)
                lineTo(18.5f, 4f); curveTo(19.33f, 4f, 20f, 4.67f, 20f, 5.5f)
                lineTo(20f, 9.5f); curveTo(20f, 10.33f, 19.33f, 11f, 18.5f, 11f)
                lineTo(14.5f, 11f); curveTo(13.67f, 11f, 13f, 10.33f, 13f, 9.5f); close()
                // Bottom-left rounded box
                moveTo(4f, 14.5f); curveTo(4f, 13.67f, 4.67f, 13f, 5.5f, 13f)
                lineTo(9.5f, 13f); curveTo(10.33f, 13f, 11f, 13.67f, 11f, 14.5f)
                lineTo(11f, 18.5f); curveTo(11f, 19.33f, 10.33f, 20f, 9.5f, 20f)
                lineTo(5.5f, 20f); curveTo(4.67f, 20f, 4f, 19.33f, 4f, 18.5f); close()
                // Bottom-right rounded box
                moveTo(13f, 14.5f); curveTo(13f, 13.67f, 13.67f, 13f, 14.5f, 13f)
                lineTo(18.5f, 13f); curveTo(19.33f, 13f, 20f, 13.67f, 20f, 14.5f)
                lineTo(20f, 18.5f); curveTo(20f, 19.33f, 19.33f, 20f, 18.5f, 20f)
                lineTo(14.5f, 20f); curveTo(13.67f, 20f, 13f, 19.33f, 13f, 18.5f); close()
            }
        }.build()
    }

    val Playground: ImageVector by lazy {
        ImageVector.Builder("Playground", 24.dp, 24.dp, 24f, 24f).apply {
            val brush = SolidColor(Color.Black)
            path(
                stroke = brush,
                strokeLineWidth = 1.75f,
                strokeLineCap = StrokeCap.Round,
                strokeLineJoin = StrokeJoin.Round,
            ) {
                // Clean diagonal transmit arrow
                moveTo(20f, 4f)
                lineTo(10.5f, 13.5f)
                moveTo(20f, 4f)
                lineTo(14f, 20f)
                lineTo(10.5f, 13.5f)
                lineTo(4f, 10f)
                close()
            }
        }.build()
    }

    val Lab: ImageVector by lazy {
        ImageVector.Builder("Lab", 24.dp, 24.dp, 24f, 24f).apply {
            val brush = SolidColor(Color.Black)
            path(
                stroke = brush,
                strokeLineWidth = 1.75f,
                strokeLineCap = StrokeCap.Round,
                strokeLineJoin = StrokeJoin.Round,
            ) {
                // Precision signal waveform
                moveTo(3f, 12f)
                lineTo(7f, 12f)
                lineTo(9.5f, 5f)
                lineTo(14.5f, 19f)
                lineTo(17f, 12f)
                lineTo(21f, 12f)
            }
        }.build()
    }

    val Inspector: ImageVector by lazy {
        ImageVector.Builder("Inspector", 24.dp, 24.dp, 24f, 24f).apply {
            val brush = SolidColor(Color.Black)
            path(
                stroke = brush,
                strokeLineWidth = 1.75f,
                strokeLineCap = StrokeCap.Round,
                strokeLineJoin = StrokeJoin.Round,
            ) {
                // Minimal terminal prompt >_
                moveTo(4.5f, 7f)
                lineTo(10f, 12f)
                lineTo(4.5f, 17f)
                moveTo(12.5f, 17f)
                lineTo(19.5f, 17f)
            }
        }.build()
    }

    val Copy: ImageVector by lazy {
        ImageVector.Builder("Copy", 24.dp, 24.dp, 24f, 24f).apply {
            val brush = SolidColor(Color.Black)
            path(
                stroke = brush,
                strokeLineWidth = 1.75f,
                strokeLineCap = StrokeCap.Round,
                strokeLineJoin = StrokeJoin.Round,
            ) {
                moveTo(9f, 9f); lineTo(19f, 9f); lineTo(19f, 19f); lineTo(9f, 19f); close()
                moveTo(5f, 15f); lineTo(5f, 5f); lineTo(15f, 5f)
            }
        }.build()
    }

    val ArrowRight: ImageVector by lazy {
        ImageVector.Builder("ArrowRight", 24.dp, 24.dp, 24f, 24f).apply {
            val brush = SolidColor(Color.Black)
            path(
                stroke = brush,
                strokeLineWidth = 1.75f,
                strokeLineCap = StrokeCap.Round,
                strokeLineJoin = StrokeJoin.Round,
            ) {
                moveTo(7f, 17f)
                lineTo(17f, 7f)
                moveTo(9f, 7f)
                lineTo(17f, 7f)
                lineTo(17f, 15f)
            }
        }.build()
    }

    val Trash: ImageVector by lazy {
        ImageVector.Builder("Trash", 24.dp, 24.dp, 24f, 24f).apply {
            val brush = SolidColor(Color.Black)
            path(
                stroke = brush,
                strokeLineWidth = 1.75f,
                strokeLineCap = StrokeCap.Round,
                strokeLineJoin = StrokeJoin.Round,
            ) {
                moveTo(4f, 7f); lineTo(20f, 7f)
                moveTo(9f, 7f); lineTo(9f, 4.5f); lineTo(15f, 4.5f); lineTo(15f, 7f)
                moveTo(6.5f, 7f); lineTo(7.5f, 19.5f); lineTo(16.5f, 19.5f); lineTo(17.5f, 7f)
            }
        }.build()
    }

    val Sun: ImageVector by lazy {
        ImageVector.Builder("Sun", 24.dp, 24.dp, 24f, 24f).apply {
            val brush = SolidColor(Color.Black)
            path(
                stroke = brush,
                strokeLineWidth = 1.75f,
                strokeLineCap = StrokeCap.Round,
                strokeLineJoin = StrokeJoin.Round,
            ) {
                moveTo(12f, 8f); arcToRelative(4f, 4f, 0f, true, true, 0f, 8f); arcToRelative(4f, 4f, 0f, true, true, 0f, -8f)
                moveTo(12f, 3f); lineTo(12f, 4.8f)
                moveTo(12f, 19.2f); lineTo(12f, 21f)
                moveTo(3f, 12f); lineTo(4.8f, 12f)
                moveTo(19.2f, 12f); lineTo(21f, 12f)
                moveTo(5.6f, 5.6f); lineTo(6.9f, 6.9f)
                moveTo(17.1f, 17.1f); lineTo(18.4f, 18.4f)
                moveTo(18.4f, 5.6f); lineTo(17.1f, 6.9f)
                moveTo(6.9f, 17.1f); lineTo(5.6f, 18.4f)
            }
        }.build()
    }

    val Moon: ImageVector by lazy {
        ImageVector.Builder("Moon", 24.dp, 24.dp, 24f, 24f).apply {
            val brush = SolidColor(Color.Black)
            path(
                stroke = brush,
                strokeLineWidth = 1.75f,
                strokeLineCap = StrokeCap.Round,
                strokeLineJoin = StrokeJoin.Round,
            ) {
                moveTo(19.5f, 14.5f)
                arcToRelative(7.5f, 7.5f, 0f, true, true, -10f, -10f)
                arcToRelative(6f, 6f, 0f, false, false, 10f, 10f)
                close()
            }
        }.build()
    }
}

/**
 * Vector rendering of the adbcom interlocking loop brand mark matching Concept C.
 */
@Composable
fun AdbcomBrandMark(
    size: Dp = 24.dp,
    surfaceColor: Color,
    primaryStroke: Color,
    secondaryStroke: Color,
) {
    Canvas(modifier = Modifier.size(size)) {
        val w = this.size.width
        val h = this.size.height
        val strokeW = w * 0.095f
        val cutW = w * 0.16f
        val rectW = w * 0.62f
        val rectH = h * 0.31f
        val topLeft = Offset((w - rectW) / 2f, (h - rectH) / 2f)
        val radius = CornerRadius(rectH / 2f, rectH / 2f)

        rotate(45f) {
            drawRoundRect(
                color = secondaryStroke,
                topLeft = topLeft,
                size = Size(rectW, rectH),
                cornerRadius = radius,
                style = Stroke(width = strokeW, cap = StrokeCap.Round, join = StrokeJoin.Round),
            )
        }
        rotate(-45f) {
            drawRoundRect(
                color = surfaceColor,
                topLeft = topLeft,
                size = Size(rectW, rectH),
                cornerRadius = radius,
                style = Stroke(width = cutW),
            )
            drawRoundRect(
                color = primaryStroke,
                topLeft = topLeft,
                size = Size(rectW, rectH),
                cornerRadius = radius,
                style = Stroke(width = strokeW, cap = StrokeCap.Round, join = StrokeJoin.Round),
            )
        }
    }
}
