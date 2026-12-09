package dev.mobra.connekt.demo.ui

import android.Manifest
import android.annotation.SuppressLint
import android.content.Context
import android.content.pm.PackageManager
import android.graphics.ImageFormat
import android.graphics.SurfaceTexture
import android.hardware.camera2.CameraCaptureSession
import android.hardware.camera2.CameraCharacteristics
import android.hardware.camera2.CameraDevice
import android.hardware.camera2.CameraManager
import android.hardware.camera2.CaptureRequest
import android.media.ImageReader
import android.os.Handler
import android.os.HandlerThread
import android.view.Surface
import android.view.TextureView
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import androidx.core.content.ContextCompat
import com.google.zxing.BarcodeFormat
import com.google.zxing.BinaryBitmap
import com.google.zxing.DecodeHintType
import com.google.zxing.PlanarYUVLuminanceSource
import com.google.zxing.common.HybridBinarizer
import com.google.zxing.qrcode.QRCodeReader
import org.json.JSONObject
import java.util.concurrent.atomic.AtomicBoolean

internal fun parseLanQrPayload(raw: String): String? {
    val trimmed = raw.trim()
    if (trimmed.startsWith("connekt://pair", ignoreCase = true)) return trimmed
    if (trimmed.startsWith("ws://") || trimmed.startsWith("wss://")) return trimmed
    val pin = trimmed.replace("-", "").replace(" ", "")
    if (pin.length == 6 && pin.all(Char::isDigit)) return pin
    if (trimmed.startsWith("{")) {
        val obj = runCatching { JSONObject(trimmed) }.getOrNull() ?: return null
        val candidate = obj.optString("ws", "").ifBlank { obj.optString("url", "") }.trim()
        if (candidate.startsWith("ws://") || candidate.startsWith("wss://")) return candidate
    }
    return null
}

@Composable
fun QrConnectDialog(
    initialUrl: String,
    onDismiss: () -> Unit,
    onConnectUrl: (String) -> Unit,
) {
    val context = LocalContext.current
    val c = ConnektTheme.colors
    var hasCameraPerm by remember {
        mutableStateOf(
            ContextCompat.checkSelfPermission(context, Manifest.permission.CAMERA) ==
                PackageManager.PERMISSION_GRANTED,
        )
    }
    val permLauncher = rememberLauncherForActivityResult(
        ActivityResultContracts.RequestPermission(),
    ) { granted ->
        hasCameraPerm = granted
    }
    LaunchedEffect(Unit) {
        if (!hasCameraPerm) {
            permLauncher.launch(Manifest.permission.CAMERA)
        }
    }

    var manualUrl by remember { mutableStateOf(initialUrl.ifBlank { "ws://192.168.1.10:9527/ws" }) }
    var scanError by remember { mutableStateOf<String?>(null) }

    Dialog(
        onDismissRequest = onDismiss,
        properties = DialogProperties(usePlatformDefaultWidth = false),
    ) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = 20.dp)
                .clip(RoundedCornerShape(16.dp))
                .background(c.surface)
                .border(1.dp, c.borderStrong, RoundedCornerShape(16.dp))
                .padding(18.dp),
            verticalArrangement = Arrangement.spacedBy(14.dp),
        ) {
            Row(
                modifier = Modifier.fillMaxWidth(),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Column(modifier = Modifier.weight(1f)) {
                    Text("Wireless Pairing / Wi-Fi", style = ConnektType.heading, color = c.text1)
                    Text(
                        "Scan a Connekt pairing QR, enter a 6-digit code, or paste URL",
                        style = ConnektType.caption,
                        color = c.text2,
                    )
                }
                TextAction(text = "Close", onClick = onDismiss)
            }

            Box(
                modifier = Modifier
                    .fillMaxWidth()
                    .aspectRatio(1.15f)
                    .clip(RoundedCornerShape(12.dp))
                    .background(Color(0xFF0E0E10))
                    .border(1.dp, c.border, RoundedCornerShape(12.dp)),
                contentAlignment = Alignment.Center,
            ) {
                if (hasCameraPerm) {
                    CameraQrPreview(
                        onQrDecoded = { text ->
                            val parsed = parseLanQrPayload(text)
                            if (parsed != null) {
                                onConnectUrl(parsed)
                            } else {
                                scanError = "Not a Connekt pairing or ws:// QR code"
                            }
                        },
                        onCameraError = { msg -> scanError = msg },
                    )
                    // Ember corner viewfinder brackets
                    val accent = c.accent
                    Canvas(modifier = Modifier.fillMaxSize().padding(34.dp)) {
                        val len = 24.dp.toPx()
                        val sw = 3.dp.toPx()
                        val w = size.width
                        val h = size.height
                        drawLine(accent, Offset(0f, 0f), Offset(len, 0f), sw, StrokeCap.Round)
                        drawLine(accent, Offset(0f, 0f), Offset(0f, len), sw, StrokeCap.Round)
                        drawLine(accent, Offset(w, 0f), Offset(w - len, 0f), sw, StrokeCap.Round)
                        drawLine(accent, Offset(w, 0f), Offset(w, len), sw, StrokeCap.Round)
                        drawLine(accent, Offset(0f, h), Offset(len, h), sw, StrokeCap.Round)
                        drawLine(accent, Offset(0f, h), Offset(0f, h - len), sw, StrokeCap.Round)
                        drawLine(accent, Offset(w, h), Offset(w - len, h), sw, StrokeCap.Round)
                        drawLine(accent, Offset(w, h), Offset(w, h - len), sw, StrokeCap.Round)
                    }
                } else {
                    Column(
                        modifier = Modifier.padding(20.dp),
                        horizontalAlignment = Alignment.CenterHorizontally,
                        verticalArrangement = Arrangement.spacedBy(10.dp),
                    ) {
                        Text(
                            "Camera permission is required to scan QR codes.",
                            style = ConnektType.caption,
                            color = Color(0xFF9A9AA5),
                            textAlign = TextAlign.Center,
                        )
                        SecondaryButton(
                            text = "Grant Camera",
                            onClick = { permLauncher.launch(Manifest.permission.CAMERA) },
                        )
                    }
                }
            }

            scanError?.let { err ->
                Text(err, style = ConnektType.caption, color = c.danger)
            }

            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Text("6-Digit Code, Pairing URI, or LAN URL", style = ConnektType.caption, color = c.text2)
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Box(modifier = Modifier.weight(1f)) {
                        InputField(
                            value = manualUrl,
                            onValueChange = { manualUrl = it; scanError = null },
                            placeholder = "482-915 or connekt://pair?...",
                        )
                    }
                    Spacer(Modifier.width(8.dp))
                    PrimaryButton(
                        text = "Pair / Go",
                        onClick = {
                            val parsed = parseLanQrPayload(manualUrl)
                            if (parsed != null) {
                                onConnectUrl(parsed)
                            } else {
                                scanError = "Enter a 6-digit code, connekt://pair URI, or ws:// URL"
                            }
                        },
                    )
                }
            }
        }
    }
}

@Composable
private fun CameraQrPreview(
    onQrDecoded: (String) -> Unit,
    onCameraError: (String) -> Unit,
) {
    val context = LocalContext.current
    val mainHandler = remember { Handler(context.mainLooper) }
    val decodedOnce = remember { AtomicBoolean(false) }

    val controller = remember {
        Camera2QrController(
            context = context,
            onDecoded = { raw ->
                if (decodedOnce.compareAndSet(false, true)) {
                    mainHandler.post { onQrDecoded(raw) }
                }
            },
            onError = { msg -> mainHandler.post { onCameraError(msg) } },
        )
    }

    DisposableEffect(Unit) {
        onDispose { controller.stop() }
    }

    AndroidView(
        modifier = Modifier.fillMaxSize(),
        factory = { ctx ->
            TextureView(ctx).apply {
                surfaceTextureListener = object : TextureView.SurfaceTextureListener {
                    override fun onSurfaceTextureAvailable(st: SurfaceTexture, w: Int, h: Int) {
                        st.setDefaultBufferSize(640, 480)
                        controller.start(Surface(st))
                    }

                    override fun onSurfaceTextureSizeChanged(st: SurfaceTexture, w: Int, h: Int) = Unit
                    override fun onSurfaceTextureDestroyed(st: SurfaceTexture): Boolean {
                        controller.stop()
                        return true
                    }

                    override fun onSurfaceTextureUpdated(st: SurfaceTexture) = Unit
                }
            }
        },
    )
}

private class Camera2QrController(
    private val context: Context,
    private val onDecoded: (String) -> Unit,
    private val onError: (String) -> Unit,
) {
    private var thread: HandlerThread? = null
    private var handler: Handler? = null
    private var camera: CameraDevice? = null
    private var session: CameraCaptureSession? = null
    private var reader: ImageReader? = null
    private var previewSurface: Surface? = null
    private val qrReader = QRCodeReader()
    private val hints = mapOf(
        DecodeHintType.POSSIBLE_FORMATS to listOf(BarcodeFormat.QR_CODE),
        DecodeHintType.TRY_HARDER to true,
    )
    private var lastDecodeMs = 0L

    @SuppressLint("MissingPermission")
    fun start(surface: Surface) {
        stop()
        previewSurface = surface
        val ht = HandlerThread("connekt-qr-cam").also { it.start() }
        thread = ht
        val h = Handler(ht.looper)
        handler = h

        val mgr = context.getSystemService(Context.CAMERA_SERVICE) as? CameraManager
        if (mgr == null) {
            onError("Camera unavailable")
            return
        }
        val cameraId = runCatching {
            mgr.cameraIdList.firstOrNull { id ->
                mgr.getCameraCharacteristics(id).get(CameraCharacteristics.LENS_FACING) ==
                    CameraCharacteristics.LENS_FACING_BACK
            } ?: mgr.cameraIdList.firstOrNull()
        }.getOrNull()
        if (cameraId == null) {
            onError("No camera found")
            return
        }

        val imgReader = ImageReader.newInstance(640, 480, ImageFormat.YUV_420_888, 2)
        reader = imgReader
        imgReader.setOnImageAvailableListener({ ir ->
            val img = ir.acquireLatestImage() ?: return@setOnImageAvailableListener
            try {
                val now = System.currentTimeMillis()
                if (now - lastDecodeMs < 150L) return@setOnImageAvailableListener
                lastDecodeMs = now

                val plane = img.planes[0]
                val w = img.width
                val hImg = img.height
                val rowStride = plane.rowStride
                val buf = plane.buffer
                val yBytes = ByteArray(w * hImg)
                if (rowStride == w) {
                    buf.get(yBytes)
                } else {
                    val rowBuf = ByteArray(rowStride)
                    for (row in 0 until hImg) {
                        val toRead = minOf(rowStride, buf.remaining())
                        buf.get(rowBuf, 0, toRead)
                        System.arraycopy(rowBuf, 0, yBytes, row * w, w)
                    }
                }
                val source = PlanarYUVLuminanceSource(yBytes, w, hImg, 0, 0, w, hImg, false)
                val bitmap = BinaryBitmap(HybridBinarizer(source))
                val res = runCatching { qrReader.decode(bitmap, hints) }.getOrNull()
                qrReader.reset()
                if (res != null && !res.text.isNullOrBlank()) {
                    onDecoded(res.text)
                }
            } finally {
                img.close()
            }
        }, h)

        runCatching {
            mgr.openCamera(
                cameraId,
                object : CameraDevice.StateCallback() {
                    override fun onOpened(dev: CameraDevice) {
                        camera = dev
                        createSession(dev, surface, imgReader.surface, h)
                    }

                    override fun onDisconnected(dev: CameraDevice) {
                        dev.close()
                    }

                    override fun onError(dev: CameraDevice, error: Int) {
                        dev.close()
                        onError("Camera open error ($error)")
                    }
                },
                h,
            )
        }.onFailure {
            onError(it.message ?: "Failed to open camera")
        }
    }

    @Suppress("DEPRECATION")
    private fun createSession(dev: CameraDevice, preview: Surface, analysis: Surface, h: Handler) {
        runCatching {
            dev.createCaptureSession(
                listOf(preview, analysis),
                object : CameraCaptureSession.StateCallback() {
                    override fun onConfigured(s: CameraCaptureSession) {
                        session = s
                        runCatching {
                            val req = dev.createCaptureRequest(CameraDevice.TEMPLATE_PREVIEW).apply {
                                addTarget(preview)
                                addTarget(analysis)
                                set(
                                    CaptureRequest.CONTROL_AF_MODE,
                                    CaptureRequest.CONTROL_AF_MODE_CONTINUOUS_PICTURE,
                                )
                            }
                            s.setRepeatingRequest(req.build(), null, h)
                        }
                    }

                    override fun onConfigureFailed(s: CameraCaptureSession) {
                        onError("Camera session failed")
                    }
                },
                h,
            )
        }.onFailure {
            onError(it.message ?: "Camera session failed")
        }
    }

    fun stop() {
        runCatching { session?.close() }
        session = null
        runCatching { camera?.close() }
        camera = null
        runCatching { reader?.close() }
        reader = null
        runCatching { previewSurface?.release() }
        previewSurface = null
        runCatching { thread?.quitSafely() }
        thread = null
        handler = null
    }
}
