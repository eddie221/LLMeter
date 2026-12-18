import { invoke, isWeb } from '../lib/backend';
import {
  Button,
  Card,
  Collapse,
  Group,
  Modal,
  Stack,
  Text,
  Textarea,
} from '@mantine/core';
import { useState } from 'react';

import type { SkillRecord, UserAccount } from '../types';
import { Bi } from '../components/Bi';
import { EmptyState, ErrorCard, Header } from '../components/common';
import { MarkdownView } from '../components/Markdown';
import { useAsyncData } from '../hooks/useAsyncData';

const SKILL_TEMPLATE = `---
name: my-skill
description: One sentence on what this skill does and when to use it.
---

# My skill

Instructions the model should follow when this skill is turned on.
`;

/** Skills that Chat can add to the system prompt. */
export function SkillsPage({ currentUser }: { currentUser: UserAccount }) {
  return (
    <Stack>
      <Header title="Skills" subtitle="Instruction packs that Chat can add to the system prompt" />
      <SkillsPanel currentUser={currentUser} />
    </Stack>
  );
}

function SkillsPanel({ currentUser }: { currentUser: UserAccount }) {
  const canEdit = currentUser.role === 'admin' && !isWeb;
  const skills = useAsyncData<SkillRecord[]>(() => invoke('list_skills'), []);
  const [editing, setEditing] = useState<{ id: number | null; content: string } | null>(null);
  const [saveError, setSaveError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const [toDelete, setToDelete] = useState<SkillRecord | null>(null);
  const [open, setOpen] = useState<number | null>(null);
  const [error, setError] = useState<string | null>(null);

  const save = async () => {
    if (!editing) return;
    setSaving(true);
    setSaveError(null);
    try {
      await invoke('save_skill', { id: editing.id, content: editing.content, requesterRole: currentUser.role });
      setEditing(null);
      await skills.reload();
    } catch (err) {
      setSaveError(String(err));
    } finally {
      setSaving(false);
    }
  };
  const remove = async () => {
    if (!toDelete) return;
    try {
      await invoke('delete_skill', { id: toDelete.id, requesterRole: currentUser.role });
      setToDelete(null);
      await skills.reload();
    } catch (err) {
      setToDelete(null);
      setError(String(err));
    }
  };

  const list = skills.data ?? [];
  return (
    <Stack gap="md">
      {skills.error || error ? <ErrorCard message={error ?? skills.error ?? ''} /> : null}
      <Group justify="space-between" align="center">
        <Text c="dimmed" size="sm">
          Skills are instruction packs in Claude's <code>SKILL.md</code> format. Turn them on in Chat with the <b>Skills</b> button; they are added to the system prompt.
        </Text>
        {canEdit ? (
          <Button size="xs" leftSection={<Bi name="plus-lg" />} onClick={() => { setSaveError(null); setEditing({ id: null, content: SKILL_TEMPLATE }); }}>New skill</Button>
        ) : null}
      </Group>
      {list.length === 0 && !skills.loading ? (
        <EmptyState title="No skills yet" description={canEdit ? 'Create one with "New skill", or paste an existing SKILL.md.' : 'An admin can add skills in the desktop app.'} />
      ) : null}
      {list.map(skill => (
        <Card key={skill.id} withBorder className="skillCard">
          <Group justify="space-between" wrap="nowrap" align="flex-start">
            <button type="button" className="skillHeader" onClick={() => setOpen(open === skill.id ? null : skill.id)}>
              <Group gap="xs" wrap="nowrap">
                <Bi name={open === skill.id ? 'chevron-down' : 'chevron-right'} />
                <Text fw={800} className="mono">{skill.name}</Text>
              </Group>
              <Text c="dimmed" size="sm" className="skillDesc">{skill.description}</Text>
            </button>
            {canEdit ? (
              <Group gap={4} wrap="nowrap">
                <Button size="compact-xs" variant="default" onClick={() => { setSaveError(null); setEditing({ id: skill.id, content: skill.content }); }}>Edit</Button>
                <Button size="compact-xs" variant="light" color="red" onClick={() => setToDelete(skill)}>Delete</Button>
              </Group>
            ) : null}
          </Group>
          <Collapse in={open === skill.id}>
            <div className="skillBody"><MarkdownView content={skill.instructions} /></div>
          </Collapse>
        </Card>
      ))}

      <Modal opened={editing !== null} onClose={() => setEditing(null)} title={editing?.id ? 'Edit skill' : 'New skill'} size="xl" centered closeOnClickOutside={false}>
        <Stack gap="sm">
          <Text c="dimmed" size="sm">Front matter needs <code>name</code> and <code>description</code>; everything after it is the instructions.</Text>
          <Textarea
            className="mono skillEditorInput"
            autosize
            minRows={14}
            maxRows={28}
            value={editing?.content ?? ''}
            onChange={e => { const content = e.currentTarget.value; setEditing(prev => (prev ? { ...prev, content } : prev)); }}
            spellCheck={false}
            aria-label="SKILL.md content"
            data-autofocus
          />
          {saveError ? <Text c="red" size="sm">{saveError}</Text> : null}
          <Group justify="flex-end">
            <Button variant="default" onClick={() => setEditing(null)}>Cancel</Button>
            <Button onClick={save} loading={saving}>Save skill</Button>
          </Group>
        </Stack>
      </Modal>
      <Modal opened={toDelete !== null} onClose={() => setToDelete(null)} title="Delete skill" size="sm" centered>
        <Stack gap="sm">
          <Text size="sm">Delete <b>{toDelete?.name}</b>? Chats that use it will stop including it.</Text>
          <Group justify="flex-end">
            <Button variant="default" onClick={() => setToDelete(null)} data-autofocus>Cancel</Button>
            <Button color="red" variant="light" onClick={remove}>Delete skill</Button>
          </Group>
        </Stack>
      </Modal>
    </Stack>
  );
}
