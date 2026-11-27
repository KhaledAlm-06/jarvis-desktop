import { spawn } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import * as fs from 'node:fs';
import * as os from 'node:os';
import * as path from 'node:path';
import type { AuditEntry, IndexedFile } from '../../shared/types';
import { isExcludedDirName } from '../indexer/scanner';
import type { SearchOptions } from '../indexer/store';
import type { CalendarService } from '../integrations/calendar';
import type { DesktopAdapter, MediaAction, WindowAction } from '../integrations/desktop';
import type { GitHubService } from '../integrations/github';
import type { GmailService } from '../integrations/gmail';
import type { AppleMusicService, MusicSearchEntity } from '../integrations/music';
import type { ScreenVisionAdapter } from '../integrations/screen';
import type { TimerManager } from '../integrations/timers';
import { fetchWebpage, isSafeExternalUrl, webSearch } from '../integrations/web';
import { appendAuditEntry, createBackup } from '../storage/backups';
import { createUnifiedDiff } from './diff';
import type { PermissionGate } from './gate';

export interface GeminiToolDeclaration {
  type: 'function';
  name: string;
  description: string;
  parameters: Record<string, unknown>;
}

export interface ShellAdapter {
  openPath(targetPath: string): Promise<string>;
  showItemInFolder(targetPath: string): void;
  trashItem(targetPath: string): Promise<void>;
  readClipboard(): string | Promise<string>;
  writeClipboard?(text: string): void;
  openExternal?(url: string): Promise<void>;
}

export interface IndexerAdapter {
  search(query: string, opts?: SearchOptions): IndexedFile[];
  notifyFileChanged(filePath: string): void;
  notifyFileRemoved(targetPath: string): void;
}

export interface ToolRegistryDeps {
  indexer: IndexerAdapter;
  shell: ShellAdapter;
  gate: PermissionGate;
  backupsDir: string;
  auditFile: string;
  getApiKey?: () => string | undefined;
  gmail?: GmailService;
  calendar?: CalendarService;
  timers?: TimerManager;
  desktop?: DesktopAdapter;
  screen?: ScreenVisionAdapter;
  github?: GitHubService;
  appleMusic?: AppleMusicService;
}

const MAX_READ_CHARS = 32_000;
const MAX_CMD_OUTPUT = 20_000;

export const GEMINI_TOOLS: GeminiToolDeclaration[] = [
  {
    type: 'function',
    name: 'search_files',
    description:
      'Search the local desktop file & full-text index instantly by filename, folder, extension, or text inside files. Always call this first when the user asks to find a file.',
    parameters: {
      type: 'object',
      properties: {
        query: {
          type: 'string',
          description: 'Search keywords from filename, path, or file contents.',
        },
        ext: {
          type: 'string',
          description: 'Optional file extension filter such as .pdf, .ts, .md, .docx.',
        },
        dir: {
          type: 'string',
          description: 'Optional directory path prefix to narrow the search.',
        },
        limit: {
          type: 'integer',
          description: 'Max number of results (default 15, max 50).',
        },
      },
      required: ['query'],
    },
  },
  {
    type: 'function',
    name: 'list_directory',
    description: 'List files and subdirectories inside a folder on the PC.',
    parameters: {
      type: 'object',
      properties: {
        dirPath: {
          type: 'string',
          description: 'Absolute path to the directory to list.',
        },
        maxEntries: {
          type: 'integer',
          description: 'Maximum entries to return (default 100).',
        },
      },
      required: ['dirPath'],
    },
  },
  {
    type: 'function',
    name: 'read_file',
    description: 'Read a text/code file from disk, optionally specifying a 1-based line range.',
    parameters: {
      type: 'object',
      properties: {
        filePath: {
          type: 'string',
          description: 'Absolute path to the file.',
        },
        startLine: {
          type: 'integer',
          description: 'Optional 1-based start line.',
        },
        endLine: {
          type: 'integer',
          description: 'Optional 1-based end line (inclusive).',
        },
      },
      required: ['filePath'],
    },
  },
  {
    type: 'function',
    name: 'search_in_files',
    description:
      'Perform a live recursive text or regex search inside files within a specific directory.',
    parameters: {
      type: 'object',
      properties: {
        dirPath: {
          type: 'string',
          description: 'Directory to search recursively.',
        },
        pattern: {
          type: 'string',
          description: 'Substring or regex pattern to match.',
        },
        ext: {
          type: 'string',
          description: 'Optional extension filter (e.g. .ts, .txt).',
        },
        isRegex: {
          type: 'boolean',
          description: 'Treat pattern as regular expression if true.',
        },
        maxMatches: {
          type: 'integer',
          description: 'Max matches to return (default 40).',
        },
      },
      required: ['dirPath', 'pattern'],
    },
  },
  {
    type: 'function',
    name: 'get_system_info',
    description:
      'Get Windows PC info: OS, username, Desktop/Documents/Downloads paths, drives, CPU, RAM, current time, and current clipboard text.',
    parameters: {
      type: 'object',
      properties: {},
    },
  },
  {
    type: 'function',
    name: 'open_file_or_folder',
    description:
      'Open a file/folder with the default Windows application, or reveal/highlight it in Windows File Explorer.',
    parameters: {
      type: 'object',
      properties: {
        targetPath: {
          type: 'string',
          description: 'Absolute path to the file or folder.',
        },
        mode: {
          type: 'string',
          enum: ['open', 'reveal'],
          description: '"open" launches with default app; "reveal" highlights in File Explorer.',
        },
      },
      required: ['targetPath'],
    },
  },
  {
    type: 'function',
    name: 'write_file',
    description:
      'Create a new file or overwrite an existing file. Requires user approval in the HUD; existing files are automatically backed up first.',
    parameters: {
      type: 'object',
      properties: {
        filePath: {
          type: 'string',
          description: 'Absolute path to write.',
        },
        content: {
          type: 'string',
          description: 'Full UTF-8 text content to write.',
        },
      },
      required: ['filePath', 'content'],
    },
  },
  {
    type: 'function',
    name: 'edit_file',
    description:
      'Make a targeted replacement in an existing text file. Requires user approval in the HUD with a diff preview; original file is automatically backed up first.',
    parameters: {
      type: 'object',
      properties: {
        filePath: {
          type: 'string',
          description: 'Absolute path to edit.',
        },
        oldText: {
          type: 'string',
          description: 'Exact existing text to replace.',
        },
        newText: {
          type: 'string',
          description: 'Replacement text.',
        },
        replaceAll: {
          type: 'boolean',
          description: 'Replace all occurrences if true (default false requires unique match).',
        },
      },
      required: ['filePath', 'oldText', 'newText'],
    },
  },
  {
    type: 'function',
    name: 'delete_file',
    description:
      'Move a file or folder to the Windows Recycle Bin. Requires user approval in the HUD.',
    parameters: {
      type: 'object',
      properties: {
        targetPath: {
          type: 'string',
          description: 'Absolute path to move to the Recycle Bin.',
        },
      },
      required: ['targetPath'],
    },
  },
  {
    type: 'function',
    name: 'move_or_rename_file',
    description:
      'Move or rename a file or folder. Requires user approval in the HUD.',
    parameters: {
      type: 'object',
      properties: {
        sourcePath: {
          type: 'string',
          description: 'Existing absolute path.',
        },
        destinationPath: {
          type: 'string',
          description: 'New absolute path.',
        },
      },
      required: ['sourcePath', 'destinationPath'],
    },
  },
  {
    type: 'function',
    name: 'run_command',
    description:
      'Execute a PowerShell command on Windows. Requires explicit user approval in the HUD.',
    parameters: {
      type: 'object',
      properties: {
        command: {
          type: 'string',
          description: 'PowerShell command to run.',
        },
        cwd: {
          type: 'string',
          description: 'Optional working directory (defaults to user home directory).',
        },
        timeoutMs: {
          type: 'integer',
          description: 'Timeout in milliseconds (default 30000, max 120000).',
        },
      },
      required: ['command'],
    },
  },
  {
    type: 'function',
    name: 'web_search',
    description:
      'Search the live web using Google Search for current facts, news, weather, docs, sports, or links.',
    parameters: {
      type: 'object',
      properties: {
        query: {
          type: 'string',
          description: 'Web search query.',
        },
      },
      required: ['query'],
    },
  },
  {
    type: 'function',
    name: 'fetch_webpage',
    description:
      'Fetch and read the text content of an external http/https webpage URL.',
    parameters: {
      type: 'object',
      properties: {
        url: {
          type: 'string',
          description: 'Public http/https URL to read.',
        },
      },
      required: ['url'],
    },
  },
  {
    type: 'function',
    name: 'open_url',
    description: 'Open a website URL in the user default web browser.',
    parameters: {
      type: 'object',
      properties: {
        url: {
          type: 'string',
          description: 'http or https URL to open.',
        },
      },
      required: ['url'],
    },
  },
  {
    type: 'function',
    name: 'media_and_volume',
    description:
      'Control Windows media playback (play/pause, next/previous track, stop) or system volume (mute, up, down).',
    parameters: {
      type: 'object',
      properties: {
        action: {
          type: 'string',
          enum: [
            'play_pause',
            'next_track',
            'prev_track',
            'stop_media',
            'volume_mute',
            'volume_up',
            'volume_down',
          ],
          description: 'Media or volume control action.',
        },
        steps: {
          type: 'integer',
          description: 'For volume_up/volume_down, number of volume steps (1-25, default 3).',
        },
      },
      required: ['action'],
    },
  },
  {
    type: 'function',
    name: 'launch_app',
    description:
      'Launch a Windows desktop or Start Menu app (e.g. Spotify, Chrome, Edge, VS Code, Discord, Terminal, Calculator, Settings).',
    parameters: {
      type: 'object',
      properties: {
        appName: {
          type: 'string',
          description: 'Application name or executable.',
        },
        args: {
          type: 'string',
          description: 'Optional command-line arguments.',
        },
      },
      required: ['appName'],
    },
  },
  {
    type: 'function',
    name: 'manage_windows',
    description:
      'List open Windows application windows, or focus, minimize, maximize, or close a window by app/title match. Closing a window requires user approval.',
    parameters: {
      type: 'object',
      properties: {
        action: {
          type: 'string',
          enum: ['list', 'focus', 'minimize', 'maximize', 'close'],
          description: 'Window action.',
        },
        query: {
          type: 'string',
          description: 'Process name or window title substring (required for focus/minimize/maximize/close).',
        },
      },
      required: ['action'],
    },
  },
  {
    type: 'function',
    name: 'set_clipboard',
    description: 'Copy text directly to the Windows clipboard.',
    parameters: {
      type: 'object',
      properties: {
        text: {
          type: 'string',
          description: 'Text to place in the clipboard.',
        },
      },
      required: ['text'],
    },
  },
  {
    type: 'function',
    name: 'set_timer_or_reminder',
    description: 'Set a countdown timer or reminder notification on Windows.',
    parameters: {
      type: 'object',
      properties: {
        label: {
          type: 'string',
          description: 'Reminder message or timer label.',
        },
        delaySeconds: {
          type: 'integer',
          description: 'Delay in seconds (1 to 86400).',
        },
      },
      required: ['label', 'delaySeconds'],
    },
  },
  {
    type: 'function',
    name: 'list_timers',
    description: 'List active timers and reminders.',
    parameters: {
      type: 'object',
      properties: {},
    },
  },
  {
    type: 'function',
    name: 'cancel_timer',
    description: 'Cancel an active timer by its ID.',
    parameters: {
      type: 'object',
      properties: {
        timerId: {
          type: 'string',
          description: 'ID of the timer to cancel.',
        },
      },
      required: ['timerId'],
    },
  },
  {
    type: 'function',
    name: 'search_emails',
    description:
      'Search the user Gmail inbox using Gmail search syntax (e.g. "is:unread", "from:boss", "in:inbox").',
    parameters: {
      type: 'object',
      properties: {
        query: {
          type: 'string',
          description: 'Gmail query (defaults to "in:inbox").',
        },
        maxResults: {
          type: 'integer',
          description: 'Max emails to return (default 10, max 25).',
        },
      },
    },
  },
  {
    type: 'function',
    name: 'read_email',
    description: 'Read the full subject, sender, and body of a Gmail message by its message ID.',
    parameters: {
      type: 'object',
      properties: {
        messageId: {
          type: 'string',
          description: 'Gmail message ID from search_emails.',
        },
      },
      required: ['messageId'],
    },
  },
  {
    type: 'function',
    name: 'create_email_draft',
    description:
      'Create a Gmail draft (or reply draft). Requires user approval in the HUD.',
    parameters: {
      type: 'object',
      properties: {
        to: {
          type: 'string',
          description: 'Recipient email address(es).',
        },
        subject: {
          type: 'string',
          description: 'Email subject line.',
        },
        body: {
          type: 'string',
          description: 'Plain-text email body.',
        },
        replyToMessageId: {
          type: 'string',
          description: 'Optional Gmail message ID being replied to (keeps thread intact).',
        },
      },
      required: ['to', 'subject', 'body'],
    },
  },
  {
    type: 'function',
    name: 'send_email',
    description:
      'Send an email via Gmail. Always requires explicit user approval in the HUD showing recipient, subject, and body.',
    parameters: {
      type: 'object',
      properties: {
        to: {
          type: 'string',
          description: 'Recipient email address(es).',
        },
        subject: {
          type: 'string',
          description: 'Email subject line.',
        },
        body: {
          type: 'string',
          description: 'Plain-text email body.',
        },
        replyToMessageId: {
          type: 'string',
          description: 'Optional Gmail message ID being replied to (keeps thread intact).',
        },
      },
      required: ['to', 'subject', 'body'],
    },
  },
  {
    type: 'function',
    name: 'list_calendar_events',
    description:
      'List upcoming events from the user primary Google Calendar.',
    parameters: {
      type: 'object',
      properties: {
        timeMin: {
          type: 'string',
          description: 'Optional RFC3339 start timestamp (defaults to now).',
        },
        timeMax: {
          type: 'string',
          description: 'Optional RFC3339 end timestamp (defaults to 7 days from now).',
        },
        maxResults: {
          type: 'integer',
          description: 'Max events to return (default 15).',
        },
      },
    },
  },
  {
    type: 'function',
    name: 'create_calendar_event',
    description:
      'Create a new event on Google Calendar. Requires user approval in the HUD.',
    parameters: {
      type: 'object',
      properties: {
        summary: {
          type: 'string',
          description: 'Event title.',
        },
        startIso: {
          type: 'string',
          description: 'RFC3339 start date-time with timezone offset (e.g. 2026-11-26T14:00:00Z).',
        },
        endIso: {
          type: 'string',
          description: 'RFC3339 end date-time with timezone offset.',
        },
        description: {
          type: 'string',
          description: 'Optional event notes.',
        },
        location: {
          type: 'string',
          description: 'Optional location or meeting link.',
        },
        attendees: {
          type: 'array',
          items: { type: 'string' },
          description: 'Optional attendee email addresses.',
        },
      },
      required: ['summary', 'startIso', 'endIso'],
    },
  },
  {
    type: 'function',
    name: 'inspect_screen',
    description:
      'Capture a screenshot of the user active Windows monitor right now and analyze it visually (errors, code, UI, charts, webpages, anything visible).',
    parameters: {
      type: 'object',
      properties: {
        question: {
          type: 'string',
          description: 'What to look for, read, debug, or explain on the screen.',
        },
      },
    },
  },
  {
    type: 'function',
    name: 'get_now_playing',
    description:
      'Get the currently playing song, artist, album, app (e.g. Apple Music, Spotify, browser), and playback status from Windows.',
    parameters: {
      type: 'object',
      properties: {},
    },
  },
  {
    type: 'function',
    name: 'apple_music_search',
    description:
      'Search the Apple Music / iTunes catalog for songs, albums, or artists (no login required).',
    parameters: {
      type: 'object',
      properties: {
        query: {
          type: 'string',
          description: 'Song title, artist, or album query.',
        },
        entity: {
          type: 'string',
          enum: ['song', 'album', 'musicArtist'],
          description: 'Search entity type (default "song").',
        },
        limit: {
          type: 'integer',
          description: 'Max results (default 5, max 15).',
        },
      },
      required: ['query'],
    },
  },
  {
    type: 'function',
    name: 'apple_music_open',
    description:
      'Search Apple Music for a song, album, or artist and open the top match directly in the Apple Music desktop app.',
    parameters: {
      type: 'object',
      properties: {
        query: {
          type: 'string',
          description: 'Song, album, or artist to open in Apple Music.',
        },
        entity: {
          type: 'string',
          enum: ['song', 'album', 'musicArtist'],
          description: 'Entity type (default "song").',
        },
      },
      required: ['query'],
    },
  },
  {
    type: 'function',
    name: 'github_list_repos',
    description: 'List the user GitHub repositories sorted by recently updated.',
    parameters: {
      type: 'object',
      properties: {
        limit: {
          type: 'integer',
          description: 'Max repositories to return (default 15).',
        },
      },
    },
  },
  {
    type: 'function',
    name: 'github_list_issues_and_prs',
    description:
      'List GitHub issues and/or pull requests for a specific repo ("owner/repo") or assigned to the user.',
    parameters: {
      type: 'object',
      properties: {
        repo: {
          type: 'string',
          description: 'Optional "owner/repo" slug. Omit to list issues assigned to you.',
        },
        state: {
          type: 'string',
          enum: ['open', 'closed', 'all'],
          description: 'Filter by state (default "open").',
        },
        type: {
          type: 'string',
          enum: ['issue', 'pr', 'all'],
          description: 'Filter by issues, PRs, or all (default "all").',
        },
        limit: {
          type: 'integer',
          description: 'Max items (default 15).',
        },
      },
    },
  },
  {
    type: 'function',
    name: 'github_get_notifications',
    description: 'Fetch GitHub notifications (unread by default).',
    parameters: {
      type: 'object',
      properties: {
        all: {
          type: 'boolean',
          description: 'Include already-read notifications if true (default false).',
        },
        limit: {
          type: 'integer',
          description: 'Max notifications (default 15).',
        },
      },
    },
  },
  {
    type: 'function',
    name: 'github_list_commits',
    description: 'List recent commits on a GitHub repository ("owner/repo").',
    parameters: {
      type: 'object',
      properties: {
        repo: {
          type: 'string',
          description: 'Repository in "owner/repo" format.',
        },
        limit: {
          type: 'integer',
          description: 'Max commits (default 10).',
        },
      },
      required: ['repo'],
    },
  },
  {
    type: 'function',
    name: 'github_create_issue',
    description:
      'Create a new GitHub issue in "owner/repo". Requires explicit user approval in the HUD.',
    parameters: {
      type: 'object',
      properties: {
        repo: {
          type: 'string',
          description: 'Repository in "owner/repo" format.',
        },
        title: {
          type: 'string',
          description: 'Issue title.',
        },
        body: {
          type: 'string',
          description: 'Optional issue markdown body.',
        },
        labels: {
          type: 'array',
          items: { type: 'string' },
          description: 'Optional labels.',
        },
      },
      required: ['repo', 'title'],
    },
  },
  {
    type: 'function',
    name: 'github_comment_issue_or_pr',
    description:
      'Post a comment on a GitHub issue or pull request. Requires explicit user approval in the HUD.',
    parameters: {
      type: 'object',
      properties: {
        repo: {
          type: 'string',
          description: 'Repository in "owner/repo" format.',
        },
        issueNumber: {
          type: 'integer',
          description: 'Issue or PR number.',
        },
        body: {
          type: 'string',
          description: 'Comment text.',
        },
      },
      required: ['repo', 'issueNumber', 'body'],
    },
  },
];

export class ToolRegistry {
  private readonly deps: ToolRegistryDeps;

  constructor(deps: ToolRegistryDeps) {
    this.deps = deps;
  }

  getDeclarations(): GeminiToolDeclaration[] {
    return GEMINI_TOOLS;
  }

  async execute(name: string, args: Record<string, unknown>): Promise<Record<string, unknown>> {
    try {
      switch (name) {
        case 'search_files':
          return this.searchFiles(args);
        case 'list_directory':
          return this.listDirectory(args);
        case 'read_file':
          return this.readFile(args);
        case 'search_in_files':
          return this.searchInFiles(args);
        case 'get_system_info':
          return await this.getSystemInfo();
        case 'open_file_or_folder':
          return await this.openFileOrFolder(args);
        case 'write_file':
          return await this.writeFile(args);
        case 'edit_file':
          return await this.editFile(args);
        case 'delete_file':
          return await this.deleteFile(args);
        case 'move_or_rename_file':
          return await this.moveOrRenameFile(args);
        case 'run_command':
          return await this.runCommand(args);
        case 'web_search':
          return await this.webSearchTool(args);
        case 'fetch_webpage':
          return await fetchWebpage(String(args.url ?? ''));
        case 'open_url':
          return await this.openUrlTool(args);
        case 'media_and_volume':
          return await this.mediaAndVolumeTool(args);
        case 'launch_app':
          return await this.launchAppTool(args);
        case 'manage_windows':
          return await this.manageWindowsTool(args);
        case 'set_clipboard':
          return this.setClipboardTool(args);
        case 'set_timer_or_reminder':
          return this.setTimerTool(args);
        case 'list_timers':
          return this.listTimersTool();
        case 'cancel_timer':
          return this.cancelTimerTool(args);
        case 'search_emails':
          return await this.searchEmailsTool(args);
        case 'read_email':
          return await this.readEmailTool(args);
        case 'create_email_draft':
          return await this.createEmailDraftTool(args);
        case 'send_email':
          return await this.sendEmailTool(args);
        case 'list_calendar_events':
          return await this.listCalendarEventsTool(args);
        case 'create_calendar_event':
          return await this.createCalendarEventTool(args);
        case 'inspect_screen':
          return await this.inspectScreenTool(args);
        case 'get_now_playing':
          return await this.getNowPlayingTool();
        case 'apple_music_search':
          return await this.appleMusicSearchTool(args);
        case 'apple_music_open':
          return await this.appleMusicOpenTool(args);
        case 'github_list_repos':
          return await this.githubListReposTool(args);
        case 'github_list_issues_and_prs':
          return await this.githubListIssuesTool(args);
        case 'github_get_notifications':
          return await this.githubNotificationsTool(args);
        case 'github_list_commits':
          return await this.githubListCommitsTool(args);
        case 'github_create_issue':
          return await this.githubCreateIssueTool(args);
        case 'github_comment_issue_or_pr':
          return await this.githubCommentIssueTool(args);
        default:
          return { ok: false, error: `Unknown tool: ${name}` };
      }
    } catch (err) {
      return {
        ok: false,
        error: err instanceof Error ? err.message : String(err),
      };
    }
  }

  private searchFiles(args: Record<string, unknown>): Record<string, unknown> {
    const query = String(args.query ?? '');
    const ext = typeof args.ext === 'string' ? args.ext : undefined;
    const dir = typeof args.dir === 'string' ? args.dir : undefined;
    const limit = typeof args.limit === 'number' ? Math.min(Math.max(args.limit, 1), 50) : 15;
    const matches = this.deps.indexer.search(query, { ext, dir, limit });
    return {
      ok: true,
      count: matches.length,
      results: matches.map((m) => ({
        path: m.path,
        name: m.name,
        size: m.size,
        modified: new Date(m.mtime).toISOString(),
        snippet: m.snippet,
      })),
    };
  }

  private listDirectory(args: Record<string, unknown>): Record<string, unknown> {
    const dirPath = path.resolve(String(args.dirPath ?? ''));
    if (!fs.existsSync(dirPath)) {
      return { ok: false, error: `Directory does not exist: ${dirPath}` };
    }
    const stat = fs.statSync(dirPath);
    if (!stat.isDirectory()) {
      return { ok: false, error: `Path is not a directory: ${dirPath}` };
    }
    const maxEntries = typeof args.maxEntries === 'number' ? Math.min(Math.max(args.maxEntries, 1), 500) : 100;
    const dirents = fs.readdirSync(dirPath, { withFileTypes: true });

    const items = dirents
      .map((d) => {
        const full = path.join(dirPath, d.name);
        let size = 0;
        let mtime = '';
        try {
          const s = fs.statSync(full);
          size = s.size;
          mtime = s.mtime.toISOString();
        } catch {
          // Ignore stat error
        }
        return {
          name: d.name,
          path: full,
          type: d.isDirectory() ? 'directory' : d.isFile() ? 'file' : 'other',
          size,
          modified: mtime,
        };
      })
      .sort((a, b) => {
        if (a.type === 'directory' && b.type !== 'directory') return -1;
        if (a.type !== 'directory' && b.type === 'directory') return 1;
        return a.name.localeCompare(b.name);
      });

    return {
      ok: true,
      dirPath,
      totalEntries: items.length,
      truncated: items.length > maxEntries,
      entries: items.slice(0, maxEntries),
    };
  }

  private readFile(args: Record<string, unknown>): Record<string, unknown> {
    const filePath = path.resolve(String(args.filePath ?? ''));
    if (!fs.existsSync(filePath)) {
      return { ok: false, error: `File not found: ${filePath}` };
    }
    const stat = fs.statSync(filePath);
    if (!stat.isFile()) {
      return { ok: false, error: `Path is not a file: ${filePath}` };
    }
    if (stat.size > 10 * 1024 * 1024) {
      return { ok: false, error: `File is too large (${stat.size} bytes) to read directly.` };
    }

    const buf = fs.readFileSync(filePath);
    if (buf.subarray(0, Math.min(buf.length, 4096)).includes(0)) {
      return {
        ok: false,
        error: `File appears to be binary (${stat.size} bytes). Use open_file_or_folder to open it in its app.`,
      };
    }

    const text = buf.toString('utf8');
    const lines = text.replace(/\r\n/g, '\n').split('\n');
    const startLine = typeof args.startLine === 'number' ? Math.max(1, Math.floor(args.startLine)) : 1;
    const endLine =
      typeof args.endLine === 'number'
        ? Math.min(lines.length, Math.max(startLine, Math.floor(args.endLine)))
        : lines.length;

    const selected = lines.slice(startLine - 1, endLine);
    let content = selected.map((line, i) => `${startLine + i}: ${line}`).join('\n');
    let truncated = false;
    if (content.length > MAX_READ_CHARS) {
      content = content.slice(0, MAX_READ_CHARS) + `\n... [truncated at ${MAX_READ_CHARS} chars]`;
      truncated = true;
    }

    return {
      ok: true,
      filePath,
      totalLines: lines.length,
      startLine,
      endLine,
      truncated,
      content,
    };
  }

  private searchInFiles(args: Record<string, unknown>): Record<string, unknown> {
    const dirPath = path.resolve(String(args.dirPath ?? ''));
    const pattern = String(args.pattern ?? '');
    if (!fs.existsSync(dirPath) || !fs.statSync(dirPath).isDirectory()) {
      return { ok: false, error: `Directory not found: ${dirPath}` };
    }
    if (!pattern) {
      return { ok: false, error: 'Search pattern cannot be empty.' };
    }

    const isRegex = Boolean(args.isRegex);
    let regex: RegExp | null = null;
    if (isRegex) {
      try {
        regex = new RegExp(pattern, 'i');
      } catch (err) {
        return { ok: false, error: `Invalid regex: ${(err as Error).message}` };
      }
    }
    const lowerPattern = pattern.toLowerCase();
    const extFilter =
      typeof args.ext === 'string' && args.ext.trim()
        ? (args.ext.startsWith('.') ? args.ext : `.${args.ext}`).toLowerCase()
        : undefined;
    const maxMatches = typeof args.maxMatches === 'number' ? Math.min(Math.max(args.maxMatches, 1), 100) : 40;

    const matches: Array<{ filePath: string; line: number; text: string }> = [];
    const stack = [dirPath];

    while (stack.length > 0 && matches.length < maxMatches) {
      const current = stack.pop()!;
      let entries: fs.Dirent[];
      try {
        entries = fs.readdirSync(current, { withFileTypes: true });
      } catch {
        continue;
      }

      for (const entry of entries) {
        if (matches.length >= maxMatches) break;
        const full = path.join(current, entry.name);
        if (entry.isSymbolicLink()) continue;
        if (entry.isDirectory()) {
          if (!isExcludedDirName(entry.name)) stack.push(full);
          continue;
        }
        if (!entry.isFile()) continue;
        if (extFilter && path.extname(entry.name).toLowerCase() !== extFilter) continue;

        try {
          const stat = fs.statSync(full);
          if (stat.size === 0 || stat.size > 1024 * 1024) continue;
          const buf = fs.readFileSync(full);
          if (buf.subarray(0, Math.min(buf.length, 2048)).includes(0)) continue;
          const lines = buf.toString('utf8').split(/\r?\n/);
          for (let i = 0; i < lines.length; i++) {
            const line = lines[i];
            const hit = regex ? regex.test(line) : line.toLowerCase().includes(lowerPattern);
            if (hit) {
              matches.push({
                filePath: full,
                line: i + 1,
                text: line.trim().slice(0, 220),
              });
              if (matches.length >= maxMatches) break;
            }
          }
        } catch {
          // Ignore unreadable file
        }
      }
    }

    return {
      ok: true,
      dirPath,
      pattern,
      matchCount: matches.length,
      truncated: matches.length >= maxMatches,
      matches,
    };
  }

  private async getSystemInfo(): Promise<Record<string, unknown>> {
    const home = os.homedir();
    const drives = await getWindowsDrives();
    let clipboardPreview = '';
    try {
      clipboardPreview = (await this.deps.shell.readClipboard()).slice(0, 2000);
    } catch {
      clipboardPreview = '';
    }

    return {
      ok: true,
      platform: os.platform(),
      release: os.release(),
      arch: os.arch(),
      hostname: os.hostname(),
      username: os.userInfo().username,
      currentTimeIso: new Date().toISOString(),
      localTime: new Date().toLocaleString(),
      paths: {
        home,
        desktop: path.join(home, 'Desktop'),
        documents: path.join(home, 'Documents'),
        downloads: path.join(home, 'Downloads'),
      },
      cpus: os.cpus().length,
      totalMemoryGb: Number((os.totalmem() / 1024 ** 3).toFixed(2)),
      freeMemoryGb: Number((os.freemem() / 1024 ** 3).toFixed(2)),
      drives,
      clipboardPreview,
    };
  }

  private async openFileOrFolder(args: Record<string, unknown>): Promise<Record<string, unknown>> {
    const targetPath = path.resolve(String(args.targetPath ?? ''));
    const mode = args.mode === 'reveal' ? 'reveal' : 'open';
    if (!fs.existsSync(targetPath)) {
      return { ok: false, error: `Path does not exist: ${targetPath}` };
    }
    if (mode === 'reveal') {
      this.deps.shell.showItemInFolder(targetPath);
      return { ok: true, mode, targetPath };
    }
    const err = await this.deps.shell.openPath(targetPath);
    if (err) {
      return { ok: false, error: err };
    }
    return { ok: true, mode, targetPath };
  }

  private async writeFile(args: Record<string, unknown>): Promise<Record<string, unknown>> {
    const filePath = path.resolve(String(args.filePath ?? ''));
    const content = String(args.content ?? '');
    const exists = fs.existsSync(filePath);
    const oldText = exists && fs.statSync(filePath).isFile() ? fs.readFileSync(filePath, 'utf8') : '';
    const diff = createUnifiedDiff(oldText, content, filePath);

    const decision = await this.deps.gate.requestApproval({
      toolName: 'write_file',
      title: exists ? `Overwrite ${path.basename(filePath)}` : `Create ${path.basename(filePath)}`,
      risk: 'write',
      targetPath: filePath,
      diff,
      args,
    });

    if (!decision.approved) {
      this.logAudit('write_file', 'rejected', `Rejected writing ${filePath}`, filePath, undefined, decision.reason);
      return { ok: false, rejected: true, error: decision.reason || 'User declined write_file.' };
    }

    const backupPath = exists ? createBackup(filePath, this.deps.backupsDir) ?? undefined : undefined;
    fs.mkdirSync(path.dirname(filePath), { recursive: true });
    fs.writeFileSync(filePath, content, 'utf8');
    this.deps.indexer.notifyFileChanged(filePath);

    this.logAudit(
      'write_file',
      'approved',
      exists ? `Overwrote ${filePath}` : `Created ${filePath}`,
      filePath,
      backupPath,
    );

    return { ok: true, filePath, overwritten: exists, backupPath, bytesWritten: Buffer.byteLength(content, 'utf8') };
  }

  private async editFile(args: Record<string, unknown>): Promise<Record<string, unknown>> {
    const filePath = path.resolve(String(args.filePath ?? ''));
    const oldText = String(args.oldText ?? '');
    const newText = String(args.newText ?? '');
    const replaceAll = Boolean(args.replaceAll);

    if (!fs.existsSync(filePath) || !fs.statSync(filePath).isFile()) {
      return { ok: false, error: `File not found: ${filePath}` };
    }
    if (!oldText) {
      return { ok: false, error: 'oldText cannot be empty.' };
    }

    const current = fs.readFileSync(filePath, 'utf8');
    const occurrences = countOccurrences(current, oldText);
    if (occurrences === 0) {
      return { ok: false, error: 'oldText was not found in the file.' };
    }
    if (occurrences > 1 && !replaceAll) {
      return {
        ok: false,
        error: `oldText matched ${occurrences} locations. Provide more context or set replaceAll=true.`,
      };
    }

    const updated = replaceAll ? current.split(oldText).join(newText) : current.replace(oldText, newText);
    const diff = createUnifiedDiff(current, updated, filePath);

    const decision = await this.deps.gate.requestApproval({
      toolName: 'edit_file',
      title: `Edit ${path.basename(filePath)}`,
      risk: 'write',
      targetPath: filePath,
      diff,
      args,
    });

    if (!decision.approved) {
      this.logAudit('edit_file', 'rejected', `Rejected editing ${filePath}`, filePath, undefined, decision.reason);
      return { ok: false, rejected: true, error: decision.reason || 'User declined edit_file.' };
    }

    const backupPath = createBackup(filePath, this.deps.backupsDir) ?? undefined;
    fs.writeFileSync(filePath, updated, 'utf8');
    this.deps.indexer.notifyFileChanged(filePath);

    this.logAudit('edit_file', 'approved', `Edited ${filePath}`, filePath, backupPath);

    return { ok: true, filePath, replacements: replaceAll ? occurrences : 1, backupPath };
  }

  private async deleteFile(args: Record<string, unknown>): Promise<Record<string, unknown>> {
    const targetPath = path.resolve(String(args.targetPath ?? ''));
    if (!fs.existsSync(targetPath)) {
      return { ok: false, error: `Path not found: ${targetPath}` };
    }
    const stat = fs.statSync(targetPath);
    const kind = stat.isDirectory() ? 'folder' : 'file';

    const decision = await this.deps.gate.requestApproval({
      toolName: 'delete_file',
      title: `Move ${kind} to Recycle Bin: ${path.basename(targetPath)}`,
      risk: 'delete',
      targetPath,
      details: `Type: ${kind} · Size: ${stat.size} bytes\nDestination: Windows Recycle Bin`,
      args,
    });

    if (!decision.approved) {
      this.logAudit('delete_file', 'rejected', `Rejected deleting ${targetPath}`, targetPath, undefined, decision.reason);
      return { ok: false, rejected: true, error: decision.reason || 'User declined delete_file.' };
    }

    await this.deps.shell.trashItem(targetPath);
    this.deps.indexer.notifyFileRemoved(targetPath);

    this.logAudit('delete_file', 'approved', `Moved to Recycle Bin: ${targetPath}`, targetPath);

    return { ok: true, targetPath, trashed: true };
  }

  private async moveOrRenameFile(args: Record<string, unknown>): Promise<Record<string, unknown>> {
    const sourcePath = path.resolve(String(args.sourcePath ?? ''));
    const destinationPath = path.resolve(String(args.destinationPath ?? ''));

    if (!fs.existsSync(sourcePath)) {
      return { ok: false, error: `Source path not found: ${sourcePath}` };
    }
    if (fs.existsSync(destinationPath)) {
      return { ok: false, error: `Destination already exists: ${destinationPath}` };
    }

    const decision = await this.deps.gate.requestApproval({
      toolName: 'move_or_rename_file',
      title: `Move/Rename ${path.basename(sourcePath)} → ${path.basename(destinationPath)}`,
      risk: 'write',
      targetPath: destinationPath,
      details: `From: ${sourcePath}\nTo:   ${destinationPath}`,
      args,
    });

    if (!decision.approved) {
      this.logAudit(
        'move_or_rename_file',
        'rejected',
        `Rejected moving ${sourcePath} -> ${destinationPath}`,
        sourcePath,
        undefined,
        decision.reason,
      );
      return { ok: false, rejected: true, error: decision.reason || 'User declined move_or_rename_file.' };
    }

    fs.mkdirSync(path.dirname(destinationPath), { recursive: true });
    fs.renameSync(sourcePath, destinationPath);
    this.deps.indexer.notifyFileRemoved(sourcePath);
    this.deps.indexer.notifyFileChanged(destinationPath);

    this.logAudit(
      'move_or_rename_file',
      'approved',
      `Moved ${sourcePath} -> ${destinationPath}`,
      destinationPath,
    );

    return { ok: true, sourcePath, destinationPath };
  }

  private async runCommand(args: Record<string, unknown>): Promise<Record<string, unknown>> {
    const command = String(args.command ?? '').trim();
    if (!command) {
      return { ok: false, error: 'Command cannot be empty.' };
    }
    const cwd = typeof args.cwd === 'string' && args.cwd.trim() ? path.resolve(args.cwd) : os.homedir();
    if (!fs.existsSync(cwd) || !fs.statSync(cwd).isDirectory()) {
      return { ok: false, error: `Working directory does not exist: ${cwd}` };
    }
    const timeoutMs =
      typeof args.timeoutMs === 'number' ? Math.min(Math.max(args.timeoutMs, 1000), 120_000) : 30_000;

    const decision = await this.deps.gate.requestApproval({
      toolName: 'run_command',
      title: 'Run PowerShell Command',
      risk: 'command',
      command,
      cwd,
      args,
    });

    if (!decision.approved) {
      this.logAudit('run_command', 'rejected', `Rejected command: ${command}`, undefined, undefined, decision.reason);
      return { ok: false, rejected: true, error: decision.reason || 'User declined run_command.' };
    }

    const result = await executePowerShell(command, cwd, timeoutMs);
    this.logAudit(
      'run_command',
      result.exitCode === 0 && !result.timedOut ? 'approved' : 'error',
      `Ran command (exit ${result.exitCode}): ${command.slice(0, 120)}`,
      undefined,
      undefined,
      cwd,
    );

    return {
      ok: result.exitCode === 0 && !result.timedOut,
      exitCode: result.exitCode,
      timedOut: result.timedOut,
      stdout: result.stdout,
      stderr: result.stderr,
    };
  }

  private logAudit(
    toolName: string,
    status: AuditEntry['status'],
    summary: string,
    targetPath?: string,
    backupPath?: string,
    details?: string,
  ): void {
    appendAuditEntry(this.deps.auditFile, {
      id: randomUUID(),
      timestamp: Date.now(),
      toolName,
      status,
      summary,
      targetPath,
      backupPath,
      details,
    });
  }

  private async webSearchTool(args: Record<string, unknown>): Promise<Record<string, unknown>> {
    const apiKey = this.deps.getApiKey?.();
    if (!apiKey) {
      return { ok: false, error: 'Gemini API key is required for web_search.' };
    }
    return webSearch(apiKey, String(args.query ?? ''));
  }

  private async openUrlTool(args: Record<string, unknown>): Promise<Record<string, unknown>> {
    const raw = String(args.url ?? '');
    const check = isSafeExternalUrl(raw);
    if (!check.ok) {
      return { ok: false, error: check.error };
    }
    if (!this.deps.shell.openExternal) {
      return { ok: false, error: 'External URL opening is unavailable in this environment.' };
    }
    await this.deps.shell.openExternal(check.url.toString());
    return { ok: true, openedUrl: check.url.toString() };
  }

  private async mediaAndVolumeTool(args: Record<string, unknown>): Promise<Record<string, unknown>> {
    if (!this.deps.desktop) {
      return { ok: false, error: 'Desktop control adapter not available.' };
    }
    const action = String(args.action ?? '') as MediaAction;
    const steps = typeof args.steps === 'number' ? args.steps : 3;
    return this.deps.desktop.controlMediaAndVolume(action, steps);
  }

  private async launchAppTool(args: Record<string, unknown>): Promise<Record<string, unknown>> {
    if (!this.deps.desktop) {
      return { ok: false, error: 'Desktop control adapter not available.' };
    }
    return this.deps.desktop.launchWindowsApp(
      String(args.appName ?? ''),
      typeof args.args === 'string' ? args.args : undefined,
    );
  }

  private async manageWindowsTool(args: Record<string, unknown>): Promise<Record<string, unknown>> {
    if (!this.deps.desktop) {
      return { ok: false, error: 'Desktop control adapter not available.' };
    }
    const action = String(args.action ?? 'list') as WindowAction;
    const query = typeof args.query === 'string' ? args.query : undefined;

    if (action === 'close') {
      if (!query?.trim()) {
        return { ok: false, error: 'query is required when closing a window.' };
      }
      const decision = await this.deps.gate.requestApproval({
        toolName: 'manage_windows',
        title: `Close Window Matching "${query}"`,
        risk: 'command',
        details: `Action: Close main window matching "${query}"`,
        args,
      });
      if (!decision.approved) {
        this.logAudit('manage_windows', 'rejected', `Rejected closing window "${query}"`, undefined, undefined, decision.reason);
        return { ok: false, rejected: true, error: decision.reason || 'User declined closing window.' };
      }
      const res = await this.deps.desktop.manageWindows('close', query);
      this.logAudit('manage_windows', res.ok ? 'approved' : 'error', res.message || `Closed window "${query}"`);
      return res;
    }

    return this.deps.desktop.manageWindows(action, query);
  }

  private setClipboardTool(args: Record<string, unknown>): Record<string, unknown> {
    if (!this.deps.shell.writeClipboard) {
      return { ok: false, error: 'Clipboard writing is unavailable.' };
    }
    const text = String(args.text ?? '');
    this.deps.shell.writeClipboard(text);
    return { ok: true, length: text.length };
  }

  private setTimerTool(args: Record<string, unknown>): Record<string, unknown> {
    if (!this.deps.timers) {
      return { ok: false, error: 'Timer manager is unavailable.' };
    }
    const label = String(args.label ?? 'Reminder');
    const delaySeconds = Number(args.delaySeconds ?? 60);
    if (!Number.isFinite(delaySeconds) || delaySeconds < 1) {
      return { ok: false, error: 'delaySeconds must be a positive number.' };
    }
    const timer = this.deps.timers.setTimer(label, delaySeconds);
    return {
      ok: true,
      timer,
      firesAtIso: new Date(timer.firesAt).toISOString(),
    };
  }

  private listTimersTool(): Record<string, unknown> {
    if (!this.deps.timers) {
      return { ok: false, error: 'Timer manager is unavailable.' };
    }
    const timers = this.deps.timers.listTimers();
    return {
      ok: true,
      count: timers.length,
      timers: timers.map((t) => ({
        ...t,
        firesAtIso: new Date(t.firesAt).toISOString(),
      })),
    };
  }

  private cancelTimerTool(args: Record<string, unknown>): Record<string, unknown> {
    if (!this.deps.timers) {
      return { ok: false, error: 'Timer manager is unavailable.' };
    }
    const id = String(args.timerId ?? '');
    const cancelled = this.deps.timers.cancelTimer(id);
    return cancelled ? { ok: true, timerId: id } : { ok: false, error: `Timer not found: ${id}` };
  }

  private async searchEmailsTool(args: Record<string, unknown>): Promise<Record<string, unknown>> {
    if (!this.deps.gmail) {
      return { ok: false, error: 'Gmail is not configured. Open Settings → Google Account to connect.' };
    }
    const query = typeof args.query === 'string' && args.query.trim() ? args.query : 'in:inbox';
    const maxResults = typeof args.maxResults === 'number' ? args.maxResults : 10;
    const emails = await this.deps.gmail.searchEmails(query, maxResults);
    return { ok: true, count: emails.length, emails };
  }

  private async readEmailTool(args: Record<string, unknown>): Promise<Record<string, unknown>> {
    if (!this.deps.gmail) {
      return { ok: false, error: 'Gmail is not configured. Open Settings → Google Account to connect.' };
    }
    const messageId = String(args.messageId ?? '').trim();
    if (!messageId) return { ok: false, error: 'messageId is required.' };
    const detail = await this.deps.gmail.readEmail(messageId);
    return { ok: true, email: detail };
  }

  private async createEmailDraftTool(args: Record<string, unknown>): Promise<Record<string, unknown>> {
    if (!this.deps.gmail) {
      return { ok: false, error: 'Gmail is not configured. Open Settings → Google Account to connect.' };
    }
    const to = String(args.to ?? '').trim();
    const subject = String(args.subject ?? '').trim();
    const body = String(args.body ?? '');
    const replyToMessageId = typeof args.replyToMessageId === 'string' ? args.replyToMessageId : undefined;
    if (!to || !subject) return { ok: false, error: 'to and subject are required.' };

    const decision = await this.deps.gate.requestApproval({
      toolName: 'create_email_draft',
      title: `Create Gmail Draft to ${to}`,
      risk: 'write',
      details: `To: ${to}\nSubject: ${subject}\n\n${body}`,
      args,
    });
    if (!decision.approved) {
      this.logAudit('create_email_draft', 'rejected', `Rejected draft to ${to}: ${subject}`, undefined, undefined, decision.reason);
      return { ok: false, rejected: true, error: decision.reason || 'User declined create_email_draft.' };
    }

    const draft = await this.deps.gmail.createDraft({ to, subject, body, replyToMessageId });
    this.logAudit('create_email_draft', 'approved', `Created Gmail draft to ${to}: ${subject}`);
    return { ok: true, draftId: draft.id, threadId: draft.threadId };
  }

  private async sendEmailTool(args: Record<string, unknown>): Promise<Record<string, unknown>> {
    if (!this.deps.gmail) {
      return { ok: false, error: 'Gmail is not configured. Open Settings → Google Account to connect.' };
    }
    const to = String(args.to ?? '').trim();
    const subject = String(args.subject ?? '').trim();
    const body = String(args.body ?? '');
    const replyToMessageId = typeof args.replyToMessageId === 'string' ? args.replyToMessageId : undefined;
    if (!to || !subject) return { ok: false, error: 'to and subject are required.' };

    const decision = await this.deps.gate.requestApproval({
      toolName: 'send_email',
      title: `Send Email to ${to}`,
      risk: 'command',
      details: `To: ${to}\nSubject: ${subject}\n\n${body}`,
      args,
    });
    if (!decision.approved) {
      this.logAudit('send_email', 'rejected', `Rejected sending email to ${to}: ${subject}`, undefined, undefined, decision.reason);
      return { ok: false, rejected: true, error: decision.reason || 'User declined send_email.' };
    }

    const sent = await this.deps.gmail.sendEmail({ to, subject, body, replyToMessageId });
    this.logAudit('send_email', 'approved', `Sent email to ${to}: ${subject}`);
    return { ok: true, messageId: sent.id, threadId: sent.threadId };
  }

  private async listCalendarEventsTool(args: Record<string, unknown>): Promise<Record<string, unknown>> {
    if (!this.deps.calendar) {
      return { ok: false, error: 'Google Calendar is not configured. Open Settings → Google Account to connect.' };
    }
    const events = await this.deps.calendar.listEvents({
      timeMin: typeof args.timeMin === 'string' ? args.timeMin : undefined,
      timeMax: typeof args.timeMax === 'string' ? args.timeMax : undefined,
      maxResults: typeof args.maxResults === 'number' ? args.maxResults : undefined,
    });
    return { ok: true, count: events.length, events };
  }

  private async createCalendarEventTool(args: Record<string, unknown>): Promise<Record<string, unknown>> {
    if (!this.deps.calendar) {
      return { ok: false, error: 'Google Calendar is not configured. Open Settings → Google Account to connect.' };
    }
    const summary = String(args.summary ?? '').trim();
    const startIso = String(args.startIso ?? '').trim();
    const endIso = String(args.endIso ?? '').trim();
    const description = typeof args.description === 'string' ? args.description : undefined;
    const location = typeof args.location === 'string' ? args.location : undefined;
    const attendees = Array.isArray(args.attendees) ? args.attendees.map(String) : undefined;
    if (!summary || !startIso || !endIso) {
      return { ok: false, error: 'summary, startIso, and endIso are required.' };
    }

    const detailsLines = [`Event: ${summary}`, `Start: ${startIso}`, `End:   ${endIso}`];
    if (location) detailsLines.push(`Location: ${location}`);
    if (attendees?.length) detailsLines.push(`Attendees: ${attendees.join(', ')}`);
    if (description) detailsLines.push('', description);

    const decision = await this.deps.gate.requestApproval({
      toolName: 'create_calendar_event',
      title: `Schedule Event: ${summary}`,
      risk: 'write',
      details: detailsLines.join('\n'),
      args,
    });
    if (!decision.approved) {
      this.logAudit('create_calendar_event', 'rejected', `Rejected calendar event: ${summary}`, undefined, undefined, decision.reason);
      return { ok: false, rejected: true, error: decision.reason || 'User declined create_calendar_event.' };
    }

    const event = await this.deps.calendar.createEvent({
      summary,
      startIso,
      endIso,
      description,
      location,
      attendees,
    });
    this.logAudit('create_calendar_event', 'approved', `Created calendar event: ${summary} (${startIso})`);
    return { ok: true, event };
  }

  private async inspectScreenTool(args: Record<string, unknown>): Promise<Record<string, unknown>> {
    if (!this.deps.screen) {
      return { ok: false, error: 'Screen Vision is unavailable in this environment.' };
    }
    const question = typeof args.question === 'string' ? args.question : '';
    return this.deps.screen.captureAndAnalyze(question);
  }

  private async getNowPlayingTool(): Promise<Record<string, unknown>> {
    if (!this.deps.desktop) {
      return { ok: false, error: 'Desktop control adapter not available.' };
    }
    const info = await this.deps.desktop.getNowPlaying();
    return { ...info };
  }

  private async appleMusicSearchTool(args: Record<string, unknown>): Promise<Record<string, unknown>> {
    if (!this.deps.appleMusic) {
      return { ok: false, error: 'Apple Music search service unavailable.' };
    }
    const query = String(args.query ?? '');
    const entity = (typeof args.entity === 'string' ? args.entity : 'song') as MusicSearchEntity;
    const limit = typeof args.limit === 'number' ? args.limit : 5;
    const results = await this.deps.appleMusic.searchCatalog(query, entity, limit);
    return { ok: true, count: results.length, results };
  }

  private async appleMusicOpenTool(args: Record<string, unknown>): Promise<Record<string, unknown>> {
    if (!this.deps.appleMusic) {
      return { ok: false, error: 'Apple Music search service unavailable.' };
    }
    if (!this.deps.shell.openExternal) {
      return { ok: false, error: 'External URI launching unavailable.' };
    }
    const query = String(args.query ?? '');
    const entity = (typeof args.entity === 'string' ? args.entity : 'song') as MusicSearchEntity;
    const results = await this.deps.appleMusic.searchCatalog(query, entity, 1);
    if (results.length === 0) {
      return { ok: false, error: `No Apple Music matches found for "${query}".` };
    }
    const top = results[0];
    try {
      await this.deps.shell.openExternal(top.appUri);
    } catch {
      await this.deps.shell.openExternal(top.webUrl);
    }
    return { ok: true, opened: top };
  }

  private async githubListReposTool(args: Record<string, unknown>): Promise<Record<string, unknown>> {
    if (!this.deps.github) {
      return { ok: false, error: 'GitHub service unavailable.' };
    }
    const limit = typeof args.limit === 'number' ? args.limit : 15;
    const repos = await this.deps.github.listRepos(limit);
    return { ok: true, count: repos.length, repos };
  }

  private async githubListIssuesTool(args: Record<string, unknown>): Promise<Record<string, unknown>> {
    if (!this.deps.github) {
      return { ok: false, error: 'GitHub service unavailable.' };
    }
    const items = await this.deps.github.listIssuesOrPrs({
      repo: typeof args.repo === 'string' ? args.repo : undefined,
      state: (typeof args.state === 'string' ? args.state : 'open') as 'open' | 'closed' | 'all',
      type: (typeof args.type === 'string' ? args.type : 'all') as 'issue' | 'pr' | 'all',
      limit: typeof args.limit === 'number' ? args.limit : 15,
    });
    return { ok: true, count: items.length, items };
  }

  private async githubNotificationsTool(args: Record<string, unknown>): Promise<Record<string, unknown>> {
    if (!this.deps.github) {
      return { ok: false, error: 'GitHub service unavailable.' };
    }
    const notifications = await this.deps.github.listNotifications(
      Boolean(args.all),
      typeof args.limit === 'number' ? args.limit : 15,
    );
    return { ok: true, count: notifications.length, notifications };
  }

  private async githubListCommitsTool(args: Record<string, unknown>): Promise<Record<string, unknown>> {
    if (!this.deps.github) {
      return { ok: false, error: 'GitHub service unavailable.' };
    }
    const repo = String(args.repo ?? '');
    const limit = typeof args.limit === 'number' ? args.limit : 10;
    const commits = await this.deps.github.listCommits(repo, limit);
    return { ok: true, count: commits.length, commits };
  }

  private async githubCreateIssueTool(args: Record<string, unknown>): Promise<Record<string, unknown>> {
    if (!this.deps.github) {
      return { ok: false, error: 'GitHub service unavailable.' };
    }
    const repo = String(args.repo ?? '').trim();
    const title = String(args.title ?? '').trim();
    const body = typeof args.body === 'string' ? args.body : undefined;
    const labels = Array.isArray(args.labels) ? args.labels.map(String) : undefined;
    if (!repo || !title) {
      return { ok: false, error: 'repo and title are required.' };
    }

    const decision = await this.deps.gate.requestApproval({
      toolName: 'github_create_issue',
      title: `Create GitHub Issue in ${repo}`,
      risk: 'write',
      details: `Repo: ${repo}\nTitle: ${title}${labels?.length ? `\nLabels: ${labels.join(', ')}` : ''}\n\n${body ?? ''}`,
      args,
    });
    if (!decision.approved) {
      this.logAudit('github_create_issue', 'rejected', `Rejected creating issue in ${repo}: ${title}`, undefined, undefined, decision.reason);
      return { ok: false, rejected: true, error: decision.reason || 'User declined github_create_issue.' };
    }

    const created = await this.deps.github.createIssue({ repo, title, body, labels });
    this.logAudit('github_create_issue', 'approved', `Created issue #${created.number} in ${repo}: ${title}`);
    return { ok: true, issue: created };
  }

  private async githubCommentIssueTool(args: Record<string, unknown>): Promise<Record<string, unknown>> {
    if (!this.deps.github) {
      return { ok: false, error: 'GitHub service unavailable.' };
    }
    const repo = String(args.repo ?? '').trim();
    const issueNumber = Number(args.issueNumber);
    const body = String(args.body ?? '');
    if (!repo || !Number.isFinite(issueNumber) || !body.trim()) {
      return { ok: false, error: 'repo, issueNumber, and body are required.' };
    }

    const decision = await this.deps.gate.requestApproval({
      toolName: 'github_comment_issue_or_pr',
      title: `Comment on ${repo}#${issueNumber}`,
      risk: 'write',
      details: `Repo: ${repo}\nIssue/PR: #${issueNumber}\n\n${body}`,
      args,
    });
    if (!decision.approved) {
      this.logAudit('github_comment_issue_or_pr', 'rejected', `Rejected comment on ${repo}#${issueNumber}`, undefined, undefined, decision.reason);
      return { ok: false, rejected: true, error: decision.reason || 'User declined github_comment_issue_or_pr.' };
    }

    const created = await this.deps.github.commentOnIssue({ repo, issueNumber, body });
    this.logAudit('github_comment_issue_or_pr', 'approved', `Commented on ${repo}#${issueNumber}`);
    return { ok: true, comment: created };
  }
}

function countOccurrences(haystack: string, needle: string): number {
  let count = 0;
  let pos = 0;
  while (true) {
    const idx = haystack.indexOf(needle, pos);
    if (idx === -1) break;
    count++;
    pos = idx + needle.length;
  }
  return count;
}

function executePowerShell(
  command: string,
  cwd: string,
  timeoutMs: number,
): Promise<{ exitCode: number | null; stdout: string; stderr: string; timedOut: boolean }> {
  return new Promise((resolve) => {
    const child = spawn('powershell.exe', ['-NoProfile', '-NonInteractive', '-Command', command], {
      cwd,
      windowsHide: true,
    });

    let stdout = '';
    let stderr = '';
    let timedOut = false;

    const timer = setTimeout(() => {
      timedOut = true;
      child.kill();
    }, timeoutMs);

    child.stdout.on('data', (chunk: Buffer) => {
      if (stdout.length < MAX_CMD_OUTPUT) {
        stdout += chunk.toString('utf8');
        if (stdout.length > MAX_CMD_OUTPUT) {
          stdout = stdout.slice(0, MAX_CMD_OUTPUT) + '\n... [stdout truncated]';
        }
      }
    });

    child.stderr.on('data', (chunk: Buffer) => {
      if (stderr.length < MAX_CMD_OUTPUT) {
        stderr += chunk.toString('utf8');
        if (stderr.length > MAX_CMD_OUTPUT) {
          stderr = stderr.slice(0, MAX_CMD_OUTPUT) + '\n... [stderr truncated]';
        }
      }
    });

    child.on('error', (err) => {
      clearTimeout(timer);
      resolve({ exitCode: -1, stdout, stderr: err.message, timedOut });
    });

    child.on('close', (code) => {
      clearTimeout(timer);
      resolve({ exitCode: code, stdout: stdout.trimEnd(), stderr: stderr.trimEnd(), timedOut });
    });
  });
}

async function getWindowsDrives(): Promise<Array<{ name: string; freeGb?: number; usedGb?: number }>> {
  if (process.platform !== 'win32') return [];
  const res = await executePowerShell(
    'Get-PSDrive -PSProvider FileSystem | Select-Object Name,Free,Used | ConvertTo-Json -Compress',
    os.homedir(),
    3000,
  );
  if (res.exitCode !== 0 || !res.stdout) return [];
  try {
    const parsed = JSON.parse(res.stdout) as
      | { Name: string; Free?: number; Used?: number }
      | Array<{ Name: string; Free?: number; Used?: number }>;
    const list = Array.isArray(parsed) ? parsed : [parsed];
    return list.map((d) => ({
      name: `${d.Name}:`,
      freeGb: typeof d.Free === 'number' ? Number((d.Free / 1024 ** 3).toFixed(1)) : undefined,
      usedGb: typeof d.Used === 'number' ? Number((d.Used / 1024 ** 3).toFixed(1)) : undefined,
    }));
  } catch {
    return [];
  }
}
