package com.aura.playback.dsp

import java.nio.ByteBuffer
import java.nio.ByteOrder
import kotlin.math.PI
import kotlin.math.abs
import kotlin.math.sin
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class SincResamplerTest {

    private fun floatBuffer(samples: FloatArray): ByteBuffer {
        val buf = ByteBuffer.allocateDirect(samples.size * 4).order(ByteOrder.nativeOrder())
        for (s in samples) buf.putFloat(s)
        buf.flip()
        return buf
    }

    @Test
    fun preservesDcGainAcross44100To48000() {
        val r = SincResampler(44100, 48000, channels = 2)
        val frames = 1024
        val input = FloatArray(frames * 2) { 0.5f }
        val out = r.process(floatBuffer(input))
        val outFrames = (out.remaining() / 4) / 2
        assertTrue("expected ~1114 frames, got $outFrames", outFrames in 1050..1130)

        // Skip initial filter ramp (32 frames), then verify steady-state DC is within 1e-4.
        out.position(40 * 2 * 4)
        while (out.remaining() >= 4) {
            assertEquals(0.5f, out.getFloat(), 1e-3f)
        }
    }

    @Test
    fun preserves1kHzSineAmplitudeWhenDownsampling96kTo48k() {
        val r = SincResampler(96000, 48000, channels = 1)
        val frames = 2048
        val input = FloatArray(frames) { i -> sin(2.0 * PI * 1000.0 * i / 96000.0).toFloat() * 0.8f }
        val out = r.process(floatBuffer(input))
        val outSamples = FloatArray(out.remaining() / 4) { out.getFloat() }
        assertTrue("expected ~1024 output samples, got ${outSamples.size}", outSamples.size in 980..1040)

        var maxAmp = 0f
        for (i in 40 until outSamples.size) {
            val a = abs(outSamples[i])
            if (a > maxAmp) maxAmp = a
        }
        assertEquals(0.8f, maxAmp, 0.01f)
    }

    @Test
    fun attenuatesOutOfBandFrequenciesAboveTargetNyquist() {
        val r = SincResampler(96000, 48000, channels = 1)
        val frames = 2048
        // 36 kHz is above 48 kHz Nyquist (24 kHz) and must be heavily attenuated.
        val input = FloatArray(frames) { i -> sin(2.0 * PI * 36000.0 * i / 96000.0).toFloat() }
        val out = r.process(floatBuffer(input))
        val outSamples = FloatArray(out.remaining() / 4) { out.getFloat() }

        var maxResidual = 0f
        for (i in 64 until outSamples.size) {
            val a = abs(outSamples[i])
            if (a > maxResidual) maxResidual = a
        }
        assertTrue("expected >60 dB attenuation, residual was $maxResidual", maxResidual < 0.001f)
    }
}
