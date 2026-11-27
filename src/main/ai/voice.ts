import { GoogleGenAI } from '@google/genai';
import { formatApiError, raceWithAbort, type InteractionsClientLike } from './gemini-agent';

export interface VoiceClientFactory {
  (apiKey: string): InteractionsClientLike;
}

const betaClientCache = new Map<string, InteractionsClientLike>();

function getBetaClient(apiKey: string): InteractionsClientLike {
  let client = betaClientCache.get(apiKey);
  if (!client) {
    client = new GoogleGenAI({
      apiKey,
      httpOptions: { apiVersion: 'v1beta' },
    }) as unknown as InteractionsClientLike;
    betaClientCache.set(apiKey, client);
  }
  return client;
}

export async function transcribeAudio(
  apiKey: string,
  wavBase64: string,
  clientFactory?: VoiceClientFactory,
  signal?: AbortSignal,
): Promise<string> {
  const client: InteractionsClientLike = clientFactory
    ? clientFactory(apiKey)
    : getBetaClient(apiKey);

  const transcribeOptions = signal
    ? { signal, maxRetries: 0, fetchOptions: { signal } }
    : { maxRetries: 0 };
  const fallbackOptions = signal
    ? { signal, maxRetries: 1, fetchOptions: { signal } }
    : { maxRetries: 1 };
  let lastError: unknown = null;

  try {
    const interaction = (await raceWithAbort(
      client.interactions.create(
        {
          model: 'gemini-3.5-transcribe',
          store: false,
          input: [
            {
              type: 'user_input',
              content: [
                {
                  type: 'audio',
                  data: wavBase64,
                  mime_type: 'audio/wav',
                },
              ],
            },
          ],
          generation_config: {
            transcription_config: {
              mode: { type: 'smart' },
            },
          },
        },
        transcribeOptions,
      ),
      signal,
    )) as { output_text?: string | null };

    const text = interaction.output_text?.trim() ?? '';
    if (text) return text;
  } catch (err) {
    if (signal?.aborted) {
      throw new DOMException('Aborted', 'AbortError');
    }
    lastError = err;
  }

  for (const fallbackModel of ['gemini-3.5-flash-lite', 'gemini-4-hydrogen'] as const) {
    if (signal?.aborted) {
      throw new DOMException('Aborted', 'AbortError');
    }
    try {
      const fallback = (await raceWithAbort(
        client.interactions.create(
          {
            model: fallbackModel,
            store: false,
            input: [
              {
                type: 'user_input',
                content: [
                  {
                    type: 'text',
                    text: 'Transcribe the spoken desktop command in this audio verbatim. Return only the transcript text, with no commentary.',
                  },
                  {
                    type: 'audio',
                    data: wavBase64,
                    mime_type: 'audio/wav',
                  },
                ],
              },
            ],
            generation_config: {
              thinking_level: fallbackModel === 'gemini-3.5-flash-lite' ? 'minimal' : 'low',
            },
          },
          fallbackOptions,
        ),
        signal,
      )) as { output_text?: string | null };

      const text = fallback.output_text?.trim() ?? '';
      if (text) return text;
    } catch (err) {
      if (signal?.aborted) {
        throw new DOMException('Aborted', 'AbortError');
      }
      lastError = err;
    }
  }

  if (lastError) {
    throw new Error(formatApiError(lastError));
  }
  return '';
}

export async function synthesizeSpeech(
  apiKey: string,
  text: string,
  voice = 'Algieba',
): Promise<string | null> {
  const cleanText = cleanMarkdownForSpeech(text);
  if (!cleanText) return null;

  const client = getBetaClient(apiKey);

  let lastError: unknown = null;
  for (const ttsModel of ['gemini-3.8-flash-lite-tts', 'gemini-3.8-flash-tts'] as const) {
    try {
      const interaction = (await client.interactions.create(
        {
          model: ttsModel,
          store: false,
          input: [
            {
              type: 'user_input',
              content: [
                {
                  type: 'text',
                  text: cleanText,
                  annotations: [
                    {
                      type: 'speech_metadata',
                      style:
                        'natural conversational human voice, relaxed warm pacing, subtle dry wit and clear articulation',
                    },
                  ],
                },
              ],
            },
          ],
          response_format: { type: 'audio' },
          generation_config: {
            speech_config: [{ voice }],
          },
        },
        { maxRetries: 1 },
      )) as { output_audio?: { data?: string } };

      if (interaction.output_audio?.data) {
        return interaction.output_audio.data;
      }
    } catch (err) {
      lastError = err;
    }
  }

  if (lastError) {
    throw new Error(formatApiError(lastError));
  }
  return null;
}

export function cleanMarkdownForSpeech(markdown: string): string {
  let text = markdown
    .replace(/```[\s\S]*?```/g, ' Code block omitted. ')
    .replace(/`([^`]+)`/g, '$1')
    .replace(/\[([^\]]+)\]\([^)]+\)/g, '$1')
    .replace(/https?:\/\/\S+/g, '')
    .replace(/[*_~#>]/g, '')
    .replace(/[A-Za-z]:\\(?:[^\s\\/:*?"<>|]+\\)+([^\s\\/:*?"<>|]+)/g, '$1')
    .replace(/\s+/g, ' ')
    .trim();

  if (text.length > 500) {
    text = text.slice(0, 497).trimEnd() + '...';
  }
  return text;
}
