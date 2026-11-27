export interface VoiceRecorderCallbacks {
  onLevel: (level: number) => void;
  onAutoStop?: () => void;
}

/**
 * Captures microphone audio via Web Audio API and encodes it as mono 16kHz PCM16 WAV.
 */
export class VoiceRecorder {
  private audioCtx: AudioContext | null = null;
  private stream: MediaStream | null = null;
  private source: MediaStreamAudioSourceNode | null = null;
  private processor: ScriptProcessorNode | null = null;
  private chunks: Float32Array[] = [];
  private sampleRate = 16000;
  private recording = false;
  private heardSpeech = false;
  private silenceStartMs = 0;

  isRecording(): boolean {
    return this.recording;
  }

  async start(callbacks: VoiceRecorderCallbacks): Promise<void> {
    if (this.recording) return;

    this.chunks = [];
    this.heardSpeech = false;
    this.silenceStartMs = 0;

    this.stream = await navigator.mediaDevices.getUserMedia({
      audio: {
        echoCancellation: true,
        noiseSuppression: true,
        channelCount: 1,
      },
    });

    this.audioCtx = new AudioContext({ sampleRate: 16000 });
    this.sampleRate = this.audioCtx.sampleRate;
    this.source = this.audioCtx.createMediaStreamSource(this.stream);
    this.processor = this.audioCtx.createScriptProcessor(2048, 1, 1);

    this.recording = true;
    const startedAt = Date.now();

    this.processor.onaudioprocess = (event) => {
      if (!this.recording) return;
      const input = event.inputBuffer.getChannelData(0);
      this.chunks.push(new Float32Array(input));

      let sumSq = 0;
      for (let i = 0; i < input.length; i++) {
        sumSq += input[i] * input[i];
      }
      const rms = Math.sqrt(sumSq / input.length);
      callbacks.onLevel(Math.min(1, rms * 6));

      if (rms > 0.018) {
        this.heardSpeech = true;
        this.silenceStartMs = 0;
      } else if (this.heardSpeech && Date.now() - startedAt > 550) {
        if (this.silenceStartMs === 0) {
          this.silenceStartMs = Date.now();
        } else if (Date.now() - this.silenceStartMs > 950) {
          callbacks.onAutoStop?.();
        }
      }
    };

    this.source.connect(this.processor);
    this.processor.connect(this.audioCtx.destination);
  }

  async stop(): Promise<string> {
    if (!this.recording) return '';
    this.recording = false;

    try {
      this.processor?.disconnect();
      this.source?.disconnect();
      this.stream?.getTracks().forEach((t) => t.stop());
      await this.audioCtx?.close();
    } catch {
      // Ignore cleanup error
    }

    this.processor = null;
    this.source = null;
    this.stream = null;
    this.audioCtx = null;

    const merged = mergeFloat32Chunks(this.chunks);
    this.chunks = [];
    if (merged.length === 0) return '';

    const wavBytes = encodeWavPcm16(merged, this.sampleRate);
    return uint8ToBase64(wavBytes);
  }
}

function mergeFloat32Chunks(chunks: Float32Array[]): Float32Array {
  let total = 0;
  for (const c of chunks) total += c.length;
  const out = new Float32Array(total);
  let offset = 0;
  for (const c of chunks) {
    out.set(c, offset);
    offset += c.length;
  }
  return out;
}

function encodeWavPcm16(samples: Float32Array, sampleRate: number): Uint8Array {
  const dataLen = samples.length * 2;
  const buffer = new ArrayBuffer(44 + dataLen);
  const view = new DataView(buffer);

  writeAscii(view, 0, 'RIFF');
  view.setUint32(4, 36 + dataLen, true);
  writeAscii(view, 8, 'WAVE');
  writeAscii(view, 12, 'fmt ');
  view.setUint32(16, 16, true);
  view.setUint16(20, 1, true); // PCM
  view.setUint16(22, 1, true); // Mono
  view.setUint32(24, sampleRate, true);
  view.setUint32(28, sampleRate * 2, true);
  view.setUint16(32, 2, true);
  view.setUint16(34, 16, true);
  writeAscii(view, 36, 'data');
  view.setUint32(40, dataLen, true);

  let offset = 44;
  for (let i = 0; i < samples.length; i++, offset += 2) {
    const s = Math.max(-1, Math.min(1, samples[i]));
    view.setInt16(offset, s < 0 ? s * 0x8000 : s * 0x7fff, true);
  }

  return new Uint8Array(buffer);
}

function writeAscii(view: DataView, offset: number, text: string): void {
  for (let i = 0; i < text.length; i++) {
    view.setUint8(offset + i, text.charCodeAt(i));
  }
}

function uint8ToBase64(bytes: Uint8Array): string {
  let binary = '';
  const chunkSize = 0x8000;
  for (let i = 0; i < bytes.length; i += chunkSize) {
    const slice = bytes.subarray(i, i + chunkSize);
    binary += String.fromCharCode(...slice);
  }
  return btoa(binary);
}
