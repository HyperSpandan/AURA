package com.aura.playback.dsp

import java.nio.ByteBuffer
import java.nio.ByteOrder
import kotlin.math.PI
import kotlin.math.abs
import kotlin.math.min
import kotlin.math.sin

/**
 * Polyphase Kaiser-windowed sinc resampler (32 taps × 64 phases with linear
 * phase interpolation, β = 9.0 for >95 dB stopband attenuation).
 *
 * Replaces Android AudioFlinger's low-tap resampler on non-USB outputs (e.g.
 * 44.1 kHz / 96 kHz → 48 kHz) while remaining bypassed for bit-perfect USB
 * DAC routes.
 */
class SincResampler(
    val inputRate: Int,
    val outputRate: Int,
    val channels: Int,
) {
    private val ratio = inputRate.toDouble() / outputRate.toDouble()
    private val table = buildTable(min(1.0, outputRate.toDouble() / inputRate.toDouble()) * CUTOFF_SCALE)

    // Circular history of the last TAPS frames per channel.
    private var history = FloatArray(TAPS * channels)
    private var head = 0
    private var pos = 0.0
    private var primed = 0
    private var outBuf: ByteBuffer = ByteBuffer.allocateDirect(0).order(ByteOrder.nativeOrder())

    /**
     * Resamples all interleaved 32-bit float frames in [input] and returns a
     * flipped direct [ByteBuffer] at [outputRate].
     */
    fun process(input: ByteBuffer): ByteBuffer {
        val inSamples = input.remaining() / 4
        val inFrames = inSamples / channels
        if (inFrames <= 0) {
            outBuf.clear()
            outBuf.flip()
            return outBuf
        }

        val maxOutFrames = ((inFrames / ratio).toInt() + TAPS + 4).coerceAtLeast(16)
        val neededBytes = maxOutFrames * channels * 4
        if (outBuf.capacity() < neededBytes) {
            outBuf = ByteBuffer.allocateDirect(neededBytes).order(ByteOrder.nativeOrder())
        } else {
            outBuf.clear()
        }

        val src = input.order(ByteOrder.nativeOrder())
        var readIdx = 0

        // Feed frames into the TAPS-long circular history and emit output frames
        // whenever our fractional input cursor `pos` is covered by the buffered window.
        while (readIdx < inFrames) {
            // Advance history by 1 frame
            val base = head * channels
            for (c in 0 until channels) {
                history[base + c] = src.getFloat()
            }
            head = (head + 1) % TAPS
            readIdx++
            if (primed < TAPS) primed++

            // Once we have at least HALF_TAPS future frames (i.e. pos <= readIdx - HALF_TAPS),
            // emit all output samples whose centered window lies inside history.
            // Window spans [center - HALF_TAPS + 1 .. center + HALF_TAPS] relative to total frames.
            // Because we only have TAPS frames in history, `head` points to (readIdx - TAPS).
            // So `center` in total-frame coordinates must satisfy: center <= readIdx - 1 - HALF_TAPS.
            while (pos <= (readIdx - 1 - HALF_TAPS).toDouble()) {
                val centerInt = kotlin.math.floor(pos).toInt()
                val frac = pos - centerInt
                val phaseF = frac * PHASES
                val p0 = phaseF.toInt().coerceIn(0, PHASES - 1)
                val p1 = p0 + 1
                val alpha = (phaseF - p0).toFloat()

                // `centerInt` relative to current `readIdx`:
                // History slot for total frame `f` (where `readIdx - TAPS <= f < readIdx`)
                // is `(head + (f - (readIdx - TAPS))) % TAPS`.
                val oldestFrame = readIdx - TAPS
                val startFrame = centerInt - HALF_TAPS + 1
                val offsetFromOldest = startFrame - oldestFrame

                val row0 = p0 * TAPS
                val row1 = p1 * TAPS

                for (c in 0 until channels) {
                    var sum = 0.0f
                    var slot = ((head + offsetFromOldest) % TAPS + TAPS) % TAPS
                    for (t in 0 until TAPS) {
                        val w0 = table[row0 + t]
                        val w1 = table[row1 + t]
                        val w = w0 + (w1 - w0) * alpha
                        sum += history[slot * channels + c] * w
                        slot = if (slot + 1 >= TAPS) 0 else slot + 1
                    }
                    outBuf.putFloat(sum)
                }
                pos += ratio
            }
        }

        // Re-base `pos` for the next buffer so it remains small and exact.
        pos -= inFrames.toDouble()
        outBuf.flip()
        return outBuf
    }

    fun flush() {
        history.fill(0f)
        head = 0
        pos = 0.0
        primed = 0
    }

    companion object {
        const val TAPS = 32
        const val HALF_TAPS = TAPS / 2
        const val PHASES = 64
        private const val BETA = 9.0
        private const val CUTOFF_SCALE = 0.94

        private fun besselI0(x: Double): Double {
            var sum = 1.0
            var term = 1.0
            val y = x * x / 4.0
            for (k in 1..25) {
                term *= y / (k * k)
                sum += term
                if (term < 1e-15 * sum) break
            }
            return sum
        }

        private fun buildTable(cutoff: Double): FloatArray {
            // PHASES + 1 rows so p1 = p0 + 1 is always in bounds without wrapping.
            val out = FloatArray((PHASES + 1) * TAPS)
            val i0Beta = besselI0(BETA)
            val half = HALF_TAPS.toDouble()
            for (p in 0..PHASES) {
                val frac = p.toDouble() / PHASES.toDouble()
                var weightSum = 0.0
                val row = DoubleArray(TAPS)
                for (t in 0 until TAPS) {
                    // Relative distance from fractional center:
                    // t = 0 .. TAPS-1 corresponds to (t - (HALF_TAPS - 1) - frac)
                    val x = (t - (HALF_TAPS - 1)) - frac
                    val n = x / half
                    val win = if (abs(n) <= 1.0) {
                        besselI0(BETA * kotlin.math.sqrt(1.0 - n * n)) / i0Beta
                    } else 0.0
                    val sinc = if (abs(x) < 1e-9) {
                        1.0
                    } else {
                        val px = PI * cutoff * x
                        sin(px) / px
                    }
                    val v = sinc * win
                    row[t] = v
                    weightSum += v
                }
                val norm = if (weightSum != 0.0) 1.0 / weightSum else 1.0
                val base = p * TAPS
                for (t in 0 until TAPS) {
                    out[base + t] = (row[t] * norm).toFloat()
                }
            }
            return out
        }
    }
}
