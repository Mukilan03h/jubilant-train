'use client';

// Meeting Bot (FR-11.5, FR-11.6): schedules the local bot service to join Google Meet and Teams
// meetings, and shows recordings as they are imported. See docs/MEETING_BOT.md.

import { useCallback, useEffect, useState } from 'react';
import { useRouter } from 'next/navigation';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { toast } from 'sonner';
import { ArrowLeft, Bot, Loader2, RefreshCw, Square, Trash2, Download, ExternalLink } from 'lucide-react';
import { Button } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
import { Label } from '@/components/ui/label';
import { Switch } from '@/components/ui/switch';
import { useRecordingState } from '@/contexts/RecordingStateContext';
import {
  BotJob,
  BotSettings,
  canDelete,
  canStop,
  describeJob,
  errorText,
  toIsoStart,
} from '@/lib/meetingBot';

const REFRESH_MS = 10_000;

export default function MeetingBotPage() {
  const router = useRouter();
  const { isRecording } = useRecordingState();

  const [settings, setSettings] = useState<BotSettings | null>(null);
  const [baseUrl, setBaseUrl] = useState('');
  const [token, setToken] = useState('');
  const [autoImport, setAutoImport] = useState(true);
  const [savingSettings, setSavingSettings] = useState(false);
  const [testing, setTesting] = useState(false);

  const [jobs, setJobs] = useState<BotJob[]>([]);
  const [listError, setListError] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);
  const [busyId, setBusyId] = useState<string | null>(null);

  const [url, setUrl] = useState('');
  const [title, setTitle] = useState('');
  const [startAt, setStartAt] = useState('');
  const [creating, setCreating] = useState(false);

  const loadSettings = useCallback(async () => {
    try {
      const s = await invoke<BotSettings>('meeting_bot_get_settings');
      setSettings(s);
      setBaseUrl(s.baseUrl);
      setAutoImport(s.autoImport);
    } catch (e) {
      toast.error(errorText(e));
    }
  }, []);

  const loadJobs = useCallback(async () => {
    setLoading(true);
    try {
      const list = await invoke<BotJob[]>('meeting_bot_list_jobs');
      list.sort((a, b) => b.startAt.localeCompare(a.startAt));
      setJobs(list);
      setListError(null);
    } catch (e) {
      setListError(errorText(e));
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => { void loadSettings(); }, [loadSettings]);

  // Refresh while the page is open; paused while Meetily records so nothing competes with it.
  useEffect(() => {
    if (!settings?.hasToken || isRecording) return;
    void loadJobs();
    const timer = setInterval(() => { if (!document.hidden) void loadJobs(); }, REFRESH_MS);
    return () => clearInterval(timer);
  }, [settings?.hasToken, isRecording, loadJobs]);

  useEffect(() => {
    const unlisten = listen<{ title: string }>('meeting-bot-imported', (event) => {
      toast.success(`Imported "${event.payload.title}"`);
      void loadJobs();
    });
    return () => { void unlisten.then(off => off()); };
  }, [loadJobs]);

  const saveSettings = async (clearToken = false) => {
    setSavingSettings(true);
    try {
      const s = await invoke<BotSettings>('meeting_bot_save_settings', {
        baseUrl,
        token: clearToken ? '' : (token.trim() || null),
        autoImport,
      });
      setSettings(s);
      setBaseUrl(s.baseUrl);
      setToken('');
      toast.success('Meeting bot settings saved');
    } catch (e) {
      toast.error(errorText(e));
    } finally {
      setSavingSettings(false);
    }
  };

  const testConnection = async () => {
    setTesting(true);
    try {
      const h = await invoke<{ version: string }>('meeting_bot_test_connection');
      toast.success(`Connected to the bot service (version ${h.version})`);
      void loadJobs();
    } catch (e) {
      toast.error(errorText(e));
    } finally {
      setTesting(false);
    }
  };

  const createJob = async (e: React.FormEvent) => {
    e.preventDefault();
    let start: string | null;
    try {
      start = toIsoStart(startAt);
    } catch (err) {
      toast.error(errorText(err));
      return;
    }
    setCreating(true);
    try {
      const job = await invoke<BotJob>('meeting_bot_create_job', {
        url,
        title: title || null,
        startAt: start,
        botName: null,
      });
      toast.success(job.status === 'scheduled' && start ? 'Bot scheduled' : 'Bot is joining');
      setUrl('');
      setTitle('');
      setStartAt('');
      void loadJobs();
    } catch (err) {
      toast.error(errorText(err));
    } finally {
      setCreating(false);
    }
  };

  const act = async (id: string, command: string, done: string) => {
    setBusyId(id);
    try {
      const result = await invoke<unknown>(command, { id });
      toast.success(done);
      if (command === 'meeting_bot_import_job' && typeof result === 'string') {
        router.push(`/meeting-details?id=${result}`);
      }
      void loadJobs();
    } catch (e) {
      toast.error(errorText(e));
    } finally {
      setBusyId(null);
    }
  };

  return (
    <div className="h-screen overflow-y-auto bg-gray-50">
      <div className="mx-auto w-full max-w-4xl px-8 py-8 space-y-6">
        <button
          type="button"
          onClick={() => router.back()}
          className="flex items-center gap-2 text-gray-600 hover:text-gray-900"
        >
          <ArrowLeft className="h-4 w-4" /> Back
        </button>

        <div>
          <h1 className="flex items-center gap-2 text-2xl font-semibold text-gray-900">
            <Bot className="h-6 w-6" /> Meeting Bot
          </h1>
          <p className="mt-1 text-sm text-gray-600">
            A notetaker joins your Google Meet and Microsoft Teams meetings from the bot service you run, and its
            recordings are transcribed here with your own transcription engine. Tell people in the meeting that it is
            recording.
          </p>
        </div>

        <section className="rounded-lg border bg-white p-5 space-y-4">
          <h2 className="font-medium text-gray-900">Bot service</h2>
          <div className="grid gap-4 sm:grid-cols-2">
            <div className="space-y-1">
              <Label htmlFor="bot-url">Address</Label>
              <Input id="bot-url" value={baseUrl} onChange={e => setBaseUrl(e.target.value)} placeholder="http://127.0.0.1:8787" />
            </div>
            <div className="space-y-1">
              <Label htmlFor="bot-token">Access token</Label>
              <Input
                id="bot-token"
                type="password"
                autoComplete="off"
                value={token}
                onChange={e => setToken(e.target.value)}
                placeholder={
                  settings?.tokenSource === 'saved' ? 'Saved (type to replace)'
                    : settings?.tokenSource === 'bot-folder' ? 'Found on this computer'
                      : 'Printed by the bot service at startup'
                }
              />
            </div>
          </div>
          <div className="flex items-center gap-3">
            <Switch id="bot-auto" checked={autoImport} onCheckedChange={setAutoImport} />
            <Label htmlFor="bot-auto" className="font-normal">
              Import finished recordings automatically, then identify speakers
            </Label>
          </div>
          <div className="flex flex-wrap gap-2">
            <Button onClick={() => saveSettings()} disabled={savingSettings}>
              {savingSettings && <Loader2 className="mr-2 h-4 w-4 animate-spin" />}Save
            </Button>
            <Button variant="outline" onClick={testConnection} disabled={testing || !settings?.hasToken}>
              {testing && <Loader2 className="mr-2 h-4 w-4 animate-spin" />}Test connection
            </Button>
            {settings?.tokenSource === 'saved' && (
              <Button variant="ghost" onClick={() => saveSettings(true)} disabled={savingSettings}>Forget token</Button>
            )}
          </div>
          <p className="text-xs text-gray-500">
            Start the service with <code>pnpm start</code> in the <code>bot</code> folder. Meetily only talks to this
            address; nothing is sent anywhere else.
          </p>
        </section>

        <section className="rounded-lg border bg-white p-5">
          <h2 className="mb-4 font-medium text-gray-900">Send a bot to a meeting</h2>
          <form onSubmit={createJob} className="grid gap-4 sm:grid-cols-2">
            <div className="space-y-1 sm:col-span-2">
              <Label htmlFor="meet-url">Meeting link</Label>
              <Input
                id="meet-url"
                value={url}
                onChange={e => setUrl(e.target.value)}
                placeholder="https://meet.google.com/abc-defg-hij or a Teams link"
                required
              />
            </div>
            <div className="space-y-1">
              <Label htmlFor="meet-title">Title (optional)</Label>
              <Input id="meet-title" value={title} onChange={e => setTitle(e.target.value)} maxLength={200} />
            </div>
            <div className="space-y-1">
              <Label htmlFor="meet-start">Join at (empty = now)</Label>
              <Input id="meet-start" type="datetime-local" value={startAt} onChange={e => setStartAt(e.target.value)} />
            </div>
            <div className="sm:col-span-2">
              <Button type="submit" disabled={creating || !settings?.hasToken || !url.trim()}>
                {creating && <Loader2 className="mr-2 h-4 w-4 animate-spin" />}
                {startAt ? 'Schedule bot' : 'Join now'}
              </Button>
            </div>
          </form>
        </section>

        <section className="rounded-lg border bg-white p-5">
          <div className="mb-4 flex items-center justify-between">
            <h2 className="font-medium text-gray-900">Bots</h2>
            <Button variant="ghost" size="sm" onClick={() => loadJobs()} disabled={loading || !settings?.hasToken}>
              <RefreshCw className={`h-4 w-4 ${loading ? 'animate-spin' : ''}`} />
            </Button>
          </div>
          {isRecording && <p className="mb-3 text-sm text-gray-500">Updates are paused while Meetily is recording.</p>}
          {listError && <p className="mb-3 text-sm text-red-600">{listError}</p>}
          {!listError && jobs.length === 0 && <p className="text-sm text-gray-500">No bots yet.</p>}
          <ul className="divide-y">
            {jobs.map(job => {
              const info = describeJob(job);
              const busy = busyId === job.id;
              return (
                <li key={job.id} className="flex flex-wrap items-start justify-between gap-3 py-3">
                  <div className="min-w-0">
                    <p className="truncate font-medium text-gray-900">{job.title}</p>
                    <p className="text-xs text-gray-500">
                      {job.platform === 'teams' ? 'Teams' : 'Google Meet'} · {new Date(job.startAt).toLocaleString()}
                    </p>
                    <p className={`mt-1 text-sm ${info.tone === 'error' ? 'text-red-600' : info.tone === 'live' ? 'text-green-700' : 'text-gray-700'}`}>
                      {info.label}
                    </p>
                    {info.detail && <p className="text-xs text-gray-500">{info.detail}</p>}
                  </div>
                  <div className="flex shrink-0 gap-2">
                    {job.meetingId && (
                      <Button size="sm" variant="outline" onClick={() => router.push(`/meeting-details?id=${job.meetingId}`)}>
                        <ExternalLink className="mr-1 h-4 w-4" /> Open
                      </Button>
                    )}
                    {!job.meetingId && job.status === 'finished' && job.recording && (
                      <Button size="sm" variant="outline" disabled={busy || isRecording}
                        onClick={() => act(job.id, 'meeting_bot_import_job', 'Recording imported')}>
                        {busy ? <Loader2 className="mr-1 h-4 w-4 animate-spin" /> : <Download className="mr-1 h-4 w-4" />} Import
                      </Button>
                    )}
                    {canStop(job) && (
                      <Button size="sm" variant="outline" disabled={busy}
                        onClick={() => act(job.id, 'meeting_bot_stop_job', job.status === 'scheduled' ? 'Bot cancelled' : 'Bot is leaving')}>
                        <Square className="mr-1 h-4 w-4" /> {job.status === 'scheduled' ? 'Cancel' : 'Stop'}
                      </Button>
                    )}
                    {canDelete(job) && (
                      <Button size="sm" variant="ghost" disabled={busy} title="Delete from the bot service"
                        onClick={() => {
                          if (job.status === 'finished' && !job.meetingId &&
                            !window.confirm('This recording has not been imported. Delete it anyway?')) return;
                          void act(job.id, 'meeting_bot_delete_job', 'Deleted');
                        }}>
                        <Trash2 className="h-4 w-4" />
                      </Button>
                    )}
                  </div>
                </li>
              );
            })}
          </ul>
        </section>
      </div>
    </div>
  );
}
