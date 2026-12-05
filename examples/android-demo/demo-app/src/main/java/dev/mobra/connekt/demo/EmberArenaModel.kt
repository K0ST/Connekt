package dev.mobra.connekt.demo

import org.json.JSONArray
import org.json.JSONObject

data class ArenaPlayer(
    val peerId: String,
    val name: String,
    val x: Float,
    val y: Float,
    val vx: Float,
    val vy: Float,
    val angle: Float,
    val charge: Float,
    val hitFlash: Float,
    val score: Int,
    val combo: Int,
    val colorIdx: Int,
    val echoTs: Long,
)

data class ArenaBullet(
    val id: Int,
    val ownerId: String,
    val x: Float,
    val y: Float,
    val vx: Float,
    val vy: Float,
    val power: Float,
    val colorIdx: Int,
)

data class ArenaOrb(
    val id: Int,
    val x: Float,
    val y: Float,
    val value: Int,
)

data class ArenaEvent(
    val kind: String,
    val x: Float,
    val y: Float,
    val colorIdx: Int,
    val targetPeerId: String,
    val value: Int,
)

data class ArenaSnapshot(
    val seq: Long = 0L,
    val receivedAtMs: Long = 0L,
    val mode: String = "free",
    val timeLeft: Float = 45f,
    val countdown: Int = 0,
    val winner: String = "",
    val players: List<ArenaPlayer> = emptyList(),
    val bullets: List<ArenaBullet> = emptyList(),
    val orbs: List<ArenaOrb> = emptyList(),
    val events: List<ArenaEvent> = emptyList(),
    val rttMs: Double = 0.0,
) {
    companion object {
        fun parse(json: String, seq: Long, myPeerId: String, nowElapsedMs: Long, prevRtt: Double): ArenaSnapshot? {
            return runCatching {
                val obj = JSONObject(json)
                val playersArr = obj.optJSONArray("p") ?: JSONArray()
                var measuredRtt = prevRtt
                val players = ArrayList<ArenaPlayer>(playersArr.length())
                for (i in 0 until playersArr.length()) {
                    val row = playersArr.optJSONArray(i) ?: continue
                    val pid = row.optString(0, "")
                    val echoTs = row.optLong(12, 0L)
                    if (pid == myPeerId && echoTs > 0L) {
                        val modNow = nowElapsedMs % 1_000_000L
                        var diff = modNow - echoTs
                        if (diff < -500_000L) diff += 1_000_000L
                        if (diff in 0L..2_000L) {
                            measuredRtt = if (prevRtt <= 0.1) diff.toDouble() else prevRtt * 0.7 + diff * 0.3
                        }
                    }
                    players.add(
                        ArenaPlayer(
                            peerId = pid,
                            name = row.optString(1, pid),
                            x = row.optDouble(2, 0.5).toFloat(),
                            y = row.optDouble(3, 0.5).toFloat(),
                            vx = row.optDouble(4, 0.0).toFloat(),
                            vy = row.optDouble(5, 0.0).toFloat(),
                            angle = row.optDouble(6, 0.0).toFloat(),
                            charge = row.optDouble(7, 0.0).toFloat(),
                            hitFlash = row.optDouble(8, 0.0).toFloat(),
                            score = row.optInt(9, 0),
                            combo = row.optInt(10, 0),
                            colorIdx = row.optInt(11, i),
                            echoTs = echoTs,
                        ),
                    )
                }

                val bulletsArr = obj.optJSONArray("b") ?: JSONArray()
                val bullets = ArrayList<ArenaBullet>(bulletsArr.length())
                for (i in 0 until bulletsArr.length()) {
                    val row = bulletsArr.optJSONArray(i) ?: continue
                    bullets.add(
                        ArenaBullet(
                            id = row.optInt(0, i),
                            ownerId = row.optString(1, ""),
                            x = row.optDouble(2, 0.5).toFloat(),
                            y = row.optDouble(3, 0.5).toFloat(),
                            vx = row.optDouble(4, 0.0).toFloat(),
                            vy = row.optDouble(5, 0.0).toFloat(),
                            power = row.optDouble(6, 0.0).toFloat(),
                            colorIdx = row.optInt(7, 0),
                        ),
                    )
                }

                val orbsArr = obj.optJSONArray("o") ?: JSONArray()
                val orbs = ArrayList<ArenaOrb>(orbsArr.length())
                for (i in 0 until orbsArr.length()) {
                    val row = orbsArr.optJSONArray(i) ?: continue
                    orbs.add(
                        ArenaOrb(
                            id = row.optInt(0, i),
                            x = row.optDouble(1, 0.5).toFloat(),
                            y = row.optDouble(2, 0.5).toFloat(),
                            value = row.optInt(3, 1),
                        ),
                    )
                }

                val evArr = obj.optJSONArray("e") ?: JSONArray()
                val events = ArrayList<ArenaEvent>(evArr.length())
                for (i in 0 until evArr.length()) {
                    val row = evArr.optJSONArray(i) ?: continue
                    events.add(
                        ArenaEvent(
                            kind = row.optString(0, ""),
                            x = row.optDouble(1, 0.5).toFloat(),
                            y = row.optDouble(2, 0.5).toFloat(),
                            colorIdx = row.optInt(3, 0),
                            targetPeerId = row.optString(4, ""),
                            value = row.optInt(5, 0),
                        ),
                    )
                }

                ArenaSnapshot(
                    seq = seq,
                    receivedAtMs = nowElapsedMs,
                    mode = obj.optString("m", "free"),
                    timeLeft = obj.optDouble("t", 45.0).toFloat(),
                    countdown = obj.optInt("cd", 0),
                    winner = obj.optString("w", ""),
                    players = players,
                    bullets = bullets,
                    orbs = orbs,
                    events = events,
                    rttMs = measuredRtt,
                )
            }.getOrNull()
        }
    }
}
