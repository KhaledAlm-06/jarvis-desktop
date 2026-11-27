import { GoogleGenAI } from '@google/genai';
import type { GeminiModelId } from '../../shared/types';
import {
  formatApiError,
  getThinkingLevelForModel,
  isOverloadError,
  type InteractionsClientLike,
} from '../ai/gemini-agent';

export interface ScreenVisionAdapter {
  captureAndAnalyze(question: string): Promise<{ ok: boolean; analysis?: string; error?: string }>;
}

const visionClientCache = new Map<string, InteractionsClientLike>();

function getVisionClient(apiKey: string): InteractionsClientLike {
  let client = visionClientCache.get(apiKey);
  if (!client) {
    client = new GoogleGenAI({
      apiKey,
      httpOptions: { apiVersion: 'v1beta' },
    }) as unknown as InteractionsClientLike;
    visionClientCache.set(apiKey, client);
  }
  return client;
}

export async function analyzeScreenImage(
  apiKey: string,
  model: GeminiModelId,
  jpegBase64: string,
  question: string,
  clientFactory?: (apiKey: string) => InteractionsClientLike,
): Promise<{ ok: boolean; analysis?: string; error?: string }> {
  const cleanQuestion =
    question.trim() ||
    "Look at what's currently on my screen and help with anything visible or answer any implied question.";
  const client = clientFactory ? clientFactory(apiKey) : getVisionClient(apiKey);

  const runModel = async (m: GeminiModelId) => {
    const res = (await client.interactions.create(
      {
        model: m,
        store: false,
        input: [
          {
            type: 'user_input',
            content: [
              { type: 'text', text: cleanQuestion },
              {
                type: 'image',
                data: jpegBase64,
                mime_type: 'image/jpeg',
              },
            ],
          },
        ],
        generation_config: {
          thinking_level: getThinkingLevelForModel(m),
        },
      },
      { maxRetries: 1 },
    )) as { output_text?: string | null };
    return res.output_text?.trim() ?? '';
  };

  try {
    let text = await runModel(model);
    if (!text) text = 'I captured the screen, but Gemini returned an empty description.';
    return { ok: true, analysis: text };
  } catch (err) {
    if (model !== 'gemini-3.5-flash-lite' && isOverloadError(err)) {
      try {
        const text = await runModel('gemini-3.5-flash-lite');
        return {
          ok: true,
          analysis: text || 'I captured the screen, but Gemini returned an empty description.',
        };
      } catch (fallbackErr) {
        return { ok: false, error: formatApiError(fallbackErr) };
      }
    }
    return { ok: false, error: formatApiError(err) };
  }
}
