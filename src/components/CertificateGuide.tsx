import { ActionIcon, Button, Card, CopyButton, Group, List, Modal, Stack, Text, Tooltip } from '@mantine/core';
import { useState } from 'react';

import { Bi } from './Bi';
import { Segmented, type SegmentOption } from './common';

type HostOs = 'macos' | 'windows' | 'linux';
type DeviceOs = HostOs | 'ios' | 'android';
type Step = { text: string; command?: string };

const HOST_OPTIONS: SegmentOption<HostOs>[] = [
  { value: 'macos', label: 'macOS' },
  { value: 'windows', label: 'Windows' },
  { value: 'linux', label: 'Linux' },
];
const DEVICE_OPTIONS: SegmentOption<DeviceOs>[] = [
  { value: 'windows', label: 'Windows' },
  { value: 'macos', label: 'macOS' },
  { value: 'ios', label: 'iPhone / iPad' },
  { value: 'android', label: 'Android' },
  { value: 'linux', label: 'Linux' },
];

/** What differs by the computer that runs LLMeter: where the file is, its address, its firewall. */
const HOST: Record<HostOs, { openFolder: Step; address: Step; firewall: string }> = {
  macos: {
    openFolder: { text: 'Open the folder with the certificate, in Terminal:', command: 'open ~/Library/"Application Support"/com.local.llmeter/tls' },
    address: { text: 'Find this computer\'s IP address, in Terminal (use en1 if en0 prints nothing):', command: 'ipconfig getifaddr en0' },
    firewall: 'If macOS asks whether LLMeter may accept incoming connections, choose Allow.',
  },
  windows: {
    openFolder: { text: 'Open the folder with the certificate, in PowerShell:', command: 'explorer "$env:APPDATA\\com.local.llmeter\\tls"' },
    address: { text: 'Find this computer\'s IP address: the IPv4 Address line, in PowerShell:', command: 'ipconfig' },
    firewall: 'If Windows Firewall asks about LLMeter, allow it on private networks.',
  },
  linux: {
    openFolder: { text: 'Open the folder with the certificate, in a terminal:', command: 'xdg-open ~/.local/share/com.local.llmeter/tls' },
    address: { text: 'Find this computer\'s IP address, in a terminal (the first one printed):', command: 'hostname -I' },
    firewall: 'If a firewall is on, allow LLMeter\'s port (with ufw: sudo ufw allow 1234/tcp).',
  },
};

const RESTART: Step = { text: 'Restart the browser. Claude Code uses the system\'s certificates too: restart it as well.' };

/** Installing llmeter-ca.crt on each system; `quick` does the same with one command. */
const DEVICE: Record<DeviceOs, { steps: Step[]; quick?: Step }> = {
  windows: {
    steps: [
      { text: 'Double-click llmeter-ca.crt and choose Install Certificate.' },
      { text: 'Choose Current User, then Next.' },
      { text: 'Choose "Place all certificates in the following store", then Browse, and pick Trusted Root Certification Authorities. The automatic choice puts it in the wrong store.' },
      { text: 'Finish, and answer Yes to the security warning.' },
      RESTART,
    ],
    quick: { text: 'Or replace steps 1 to 4 with this command in PowerShell, in the folder with the file:', command: 'certutil -user -addstore Root llmeter-ca.crt' },
  },
  macos: {
    steps: [
      { text: 'Double-click llmeter-ca.crt. Keychain Access opens; add it to the login keychain.' },
      { text: 'Find "LLMeter local CA" in the login keychain and double-click it.' },
      { text: 'Open Trust, set "When using this certificate" to Always Trust, close the window and enter your Mac password.' },
      RESTART,
    ],
    quick: { text: 'Or replace steps 1 to 3 with this command in Terminal, in the folder with the file:', command: 'security add-trusted-cert -r trustRoot -k ~/Library/Keychains/login.keychain-db llmeter-ca.crt' },
  },
  ios: {
    steps: [
      { text: 'Open llmeter-ca.crt. The device says that a profile was downloaded.' },
      { text: 'Open Settings > General > VPN & Device Management, choose "LLMeter local CA" and tap Install.' },
      { text: 'Open Settings > General > About > Certificate Trust Settings and turn on "LLMeter local CA". Without this step Safari still shows a warning.' },
    ],
  },
  android: {
    steps: [
      { text: 'Open Settings > Security & privacy > More security settings > Encryption & credentials > Install a certificate > CA certificate. Menu names differ by brand; searching Settings for "certificate" also finds it.' },
      { text: 'Choose Install anyway and pick llmeter-ca.crt. Most apps other than browsers ignore certificates added this way.' },
    ],
  },
  linux: {
    steps: [
      { text: 'On Debian and Ubuntu, run this in the folder with the file:', command: 'sudo cp llmeter-ca.crt /usr/local/share/ca-certificates/ && sudo update-ca-certificates' },
      { text: 'Browsers may keep their own list: import the file in the browser\'s certificate settings, under Authorities.' },
      RESTART,
    ],
  },
};

function currentOs(): HostOs {
  if (/Windows/.test(navigator.userAgent)) return 'windows';
  return /Mac/.test(navigator.userAgent) ? 'macos' : 'linux';
}

function transferStep(host: HostOs, device: DeviceOs): Step {
  const airdrop = host === 'macos' && (device === 'macos' || device === 'ios');
  const how = airdrop ? 'with AirDrop' : device === 'ios' || device === 'android' ? 'by email or a cloud drive' : 'with a USB drive, a shared folder or a cloud drive';
  return { text: `Send llmeter-ca.crt to the other device, for example ${how}. Never send llmeter-ca-key.pem.` };
}

function StepText({ step }: { step: Step }) {
  return (
    <>
      {step.text}
      {step.command ? (
        <Group gap="xs" wrap="nowrap" mt={6}>
          <pre className="codeSample well" style={{ flex: 1, minWidth: 0 }}>{step.command}</pre>
          <CopyButton value={step.command} timeout={1600}>
            {({ copied, copy }) => (
              <Tooltip label={copied ? 'Copied' : 'Copy command'} withArrow>
                <ActionIcon variant="default" size="lg" aria-label={copied ? 'Copied' : 'Copy command'} onClick={copy}>
                  <Bi name={copied ? 'check-lg' : 'clipboard'} />
                </ActionIcon>
              </Tooltip>
            )}
          </CopyButton>
        </Group>
      ) : null}
    </>
  );
}

function Steps({ title, steps }: { title: string; steps: Step[] }) {
  return (
    <div>
      <Text component="h3" className="lbl" mb={8}>{title}</Text>
      <List type="ordered" size="sm" spacing="xs" styles={{ itemWrapper: { display: 'inline' } }}>
        {steps.map(step => <List.Item key={step.text}><StepText step={step} /></List.Item>)}
      </List>
    </div>
  );
}

/** Opens the steps for trusting LLMeter's certificate on a device that connects to it. */
export function CertificateGuide() {
  const [opened, setOpened] = useState(false);
  const [host, setHost] = useState<HostOs>(currentOs);
  const [device, setDevice] = useState<DeviceOs>('windows');
  const { openFolder, address, firewall } = HOST[host];
  const { steps, quick } = DEVICE[device];
  return (
    <Card withBorder className="appSettingsCard">
      <Group justify="space-between" wrap="nowrap">
        <div>
          <Text component="h2" className="lbl cardTitle">Connect other devices</Text>
          <Text c="dimmed" size="sm">Other devices connect with https:// and have to trust LLMeter's certificate once.</Text>
        </div>
        <Button onClick={() => setOpened(true)} style={{ flexShrink: 0 }}>Installation guide</Button>
      </Group>
      <Modal opened={opened} onClose={() => setOpened(false)} title="Install the certificate" centered size="xl">
        <Stack gap="lg">
          <div>
            <Text size="sm" fw={600} mb={6}>LLMeter runs on</Text>
            <Segmented label="LLMeter runs on" options={HOST_OPTIONS} value={host} onSelect={setHost} />
          </div>
          <div>
            <Text size="sm" fw={600} mb={6}>Install the certificate on</Text>
            <Segmented label="Install the certificate on" options={DEVICE_OPTIONS} value={device} onSelect={setDevice} />
          </div>
          <Steps
            title="On the computer that runs LLMeter"
            steps={[
              { text: `On Server & models, open the server's Settings, set Host to 0.0.0.0, turn on Allow non-localhost bind, save, restart LLMeter and turn the API server on. This creates the certificate. ${firewall}` },
              openFolder,
              transferStep(host, device),
              address,
            ]}
          />
          <div>
            <Steps title="On the other device" steps={steps} />
            {quick ? <Text component="div" size="sm" mt="sm"><StepText step={quick} /></Text> : null}
          </div>
          <Text size="sm">Then open https://&lt;the IP address&gt;:1234 on that device, with your own port if you changed it. If there is no warning, it worked.</Text>
        </Stack>
      </Modal>
    </Card>
  );
}
