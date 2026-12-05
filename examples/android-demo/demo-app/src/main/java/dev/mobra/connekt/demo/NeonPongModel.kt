package dev.mobra.connekt.demo

import org.json.JSONArray
import org.json.JSONObject

data class PongPaddle(
    val peerId: String,
    val name: String,
    val edge: Int,
    val pos: Float,
    val halfLen: Float,
    val score: Int,
    val smashGlow: Float,
    val smashCd: Float,
    val colorIdx: Int,
    val echoTs: Long,
)

data class PongBall(
    val x: Float = 0.5f,
    val y: Float = 0.5f,
    val vx: Float = 0f,
    val vy: Float = 0f,
    val hot: Float = 0f,
    val colorIdx: Int = 0,
    val serveTimer: Float = 0.5f,
    val serveAngle: Float = 1.57f,
)

data class PongEvent(
    val kind: String,
    val x: Float,
    val y: Float,
    val colorIdx: Int,
    val targetPeerId: String,
    val value: Int,
)

data class PongSnapshot(
    val seq: Long = 0L,
    val receivedAtMs: Long = 0L,
    val mode: String = "free",
    val countdown: Int = 0,
    val winner: String = "",
    val rally: Int = 0,
    val bestRally: Int = 0,
    val ball: PongBall = PongBall(),
    val paddles: List<PongPaddle> = emptyList(),
    val events: List<PongEvent> = emptyList(),
    val rttMs: Double = 0.0,
) {
    companion object {
        fun parse(json: String, seq: Long, myPeerId: String, nowElapsedMs: Long, prevRtt: Double): PongSnapshot? {
            return runCatching {
                val obj = JSONObject(json)
                val pArr = obj.optJSONArray("p") ?: JSONArray()
                var measuredRtt = prevRtt
                val paddles = ArrayList<PongPaddle>(pArr.length())
                for (i in 0 until pArr.length()) {
                    val row = pArr.optJSONArray(i) ?: continue
                    val pid = row.optString(0, "")
                    val echoTs = row.optLong(9, 0L)
                    if (pid == myPeerId && echoTs > 0L) {
                        val modNow = nowElapsedMs % 1_000_000L
                        var diff = modNow - echoTs
                        if (diff < -500_000L) diff += 1_000_000L
                        if (diff in 0L..2_000L) {
                            measuredRtt = if (prevRtt <= 0.1) diff.toDouble() else prevRtt * 0.7 + diff * 0.3
                        }
                    }
                    paddles.add(
                        PongPaddle(
                            peerId = pid,
                            name = row.optString(1, pid),
                            edge = row.optInt(2, i),
                            pos = row.optDouble(3, 0.5).toFloat(),
                            halfLen = row.optDouble(4, 0.115).toFloat(),
                            score = row.optInt(5, 0),
                            smashGlow = row.optDouble(6, 0.0).toFloat(),
                            smashCd = row.optDouble(7, 0.0).toFloat(),
                            colorIdx = row.optInt(8, i),
                            echoTs = echoTs,
                        ),
                    )
                }

                val bArr = obj.optJSONArray("b")
                val ball = if (bArr != null && bArr.length() >= 8) {
                    PongBall(
                        x = bArr.optDouble(0, 0.5).toFloat(),
                        y = bArr.optDouble(1, 0.5).toFloat(),
                        vx = bArr.optDouble(2, 0.0).toFloat(),
                        vy = bArr.optDouble(3, 0.0).toFloat(),
                        hot = bArr.optDouble(4, 0.0).toFloat(),
                        colorIdx = bArr.optInt(5, 0),
                        serveTimer = bArr.optDouble(6, 0.0).toFloat(),
                        serveAngle = bArr.optDouble(7, 1.57).toFloat(),
                    )
                } else {
                    PongBall()
                }

                val evArr = obj.optJSONArray("e") ?: JSONArray()
                val events = ArrayList<PongEvent>(evArr.length())
                for (i in 0 until evArr.length()) {
                    val row = evArr.optJSONArray(i) ?: continue
                    events.add(
                        PongEvent(
                            kind = row.optString(0, ""),
                            x = row.optDouble(1, 0.5).toFloat(),
                            y = row.optDouble(2, 0.5).toFloat(),
                            colorIdx = row.optInt(3, 0),
                            targetPeerId = row.optString(4, ""),
                            value = row.optInt(5, 0),
                        ),
                    )
                }

                PongSnapshot(
                    seq = seq,
                    receivedAtMs = nowElapsedMs,
                    mode = obj.optString("m", "free"),
                    countdown = obj.optInt("cd", 0),
                    winner = obj.optString("w", ""),
                    rally = obj.optInt("r", 0),
                    bestRally = obj.optInt("br", 0),
                    ball = ball,
                    paddles = paddles,
                    events = events,
                    rttMs = measuredRtt,
                )
            }.getOrNull()
        }
    }
}
