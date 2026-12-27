import { Accordion, ActionIcon, Card, CopyButton, Group, List, Stack, Text, Tooltip } from '@mantine/core';

import { Bi } from './Bi';

type Step = { text: string; command?: string };

const DEVICES: { id: string; label: string; steps: Step[] }[] = [
  {
    id: 'windows',
    label: 'Windows',
    steps: [
      { text: 'Double-click llmeter-ca.crt and choose Install Certificate.' },
      { text: 'Choose Current User, then Next.' },
      { text: 'Choose "Place all certificates in the following store", then Browse, and pick Trusted Root Certification Authorities. The automatic choice puts it in the wrong store.' },
      { text: 'Finish, and answer Yes to the security warning.' },
      { text: 'Or do all of this with one command in PowerShell, in the folder with the file:', command: 'certutil -user -addstore Root llmeter-ca.crt' },
    ],
  },
  {
    id: 'macos',
    label: 'macOS',
    steps: [
      { text: 'Double-click llmeter-ca.crt. Keychain Access opens; add it to the login keychain.' },
      { text: 'Find "LLMeter local CA" in the login keychain and double-click it.' },
      { text: 'Open Trust, set "When using this certificate" to Always Trust, close the window and enter your Mac password.' },
      { text: 'Or do all of this with one command in Terminal, in the folder with the file:', command: 'security add-trusted-cert -r trustRoot -k ~/Library/Keychains/login.keychain-db llmeter-ca.crt' },
    ],
  },
  {
    id: 'ios',
    label: 'iPhone and iPad',
    steps: [
      { text: 'Send llmeter-ca.crt to the device (AirDrop, or save it to Files) and open it. It says that a profile was downloaded.' },
      { text: 'Open Settings > General > VPN & Device Management, choose "LLMeter local CA" and tap Install.' },
      { text: 'Open Settings > General > About > Certificate Trust Settings and turn on "LLMeter local CA". Without this step Safari still shows a warning.' },
    ],
  },
  {
    id: 'android',
    label: 'Android',
    steps: [
      { text: 'Save llmeter-ca.crt on the device.' },
      { text: 'Open Settings > Security & privacy > More security settings > Encryption & credentials > Install a certificate > CA certificate. Menu names differ by brand; searching Settings for "certificate" also finds it.' },
      { text: 'Choose Install anyway and pick the file. Most apps other than browsers ignore certificates added this way.' },
    ],
  },
  {
    id: 'linux',
    label: 'Linux (Debian and Ubuntu)',
    steps: [
      { text: 'In the folder with the file, run:', command: 'sudo cp llmeter-ca.crt /usr/local/share/ca-certificates/ && sudo update-ca-certificates' },
      { text: 'Browsers on Linux may keep their own list: import the file in the browser\'s certificate settings, under Authorities.' },
    ],
  },
  {
    id: 'clients',
    label: 'Claude Code and other API clients',
    steps: [
      { text: 'Claude Code uses the certificates of the system, so the steps for that system are enough. Restart it afterwards. If it was installed with npm on Node.js older than 22.15, or still reports a certificate error, set the variable below.' },
      { text: 'Node.js programs, macOS and Linux:', command: 'export NODE_EXTRA_CA_CERTS=/path/to/llmeter-ca.crt' },
      { text: 'Node.js programs, Windows (then open a new terminal):', command: 'setx NODE_EXTRA_CA_CERTS "C:\\path\\to\\llmeter-ca.crt"' },
      { text: 'curl:', command: 'curl --cacert llmeter-ca.crt https://<this computer\'s IP>:1234/v1/models -H "Authorization: Bearer <key>"' },
    ],
  },
];

/** How to trust LLMeter's certificate on the devices that connect to it. */
export function CertificateGuide() {
  return (
    <Card withBorder className="appSettingsCard">
      <Stack gap="md">
        <div>
          <Text component="h2" className="lbl cardTitle">Connect other devices</Text>
          <Text c="dimmed" size="sm">Other devices connect with https:// so passwords, API keys and chats are encrypted. Each device has to trust LLMeter's certificate once. This computer needs nothing when it uses http://localhost.</Text>
        </div>
        <List type="ordered" size="sm" spacing="xs">
          <List.Item>On Server &amp; models, open the server's Settings, set Host to 0.0.0.0, turn on Allow non-localhost bind, save, restart LLMeter and turn the API server on. This creates the certificate.</List.Item>
          <List.Item>Copy llmeter-ca.crt to the other device. Its folder is under HTTPS certificate above. Never copy or share llmeter-ca-key.pem.</List.Item>
          <List.Item>Install it with the steps for that device below, then restart the browser.</List.Item>
          <List.Item>Open https://&lt;this computer's IP&gt;:1234 (use your own port if you changed it). If there is no warning, it worked.</List.Item>
        </List>
        <Accordion variant="separated">
          {DEVICES.map(device => (
            <Accordion.Item key={device.id} value={device.id}>
              <Accordion.Control>{device.label}</Accordion.Control>
              <Accordion.Panel>
                <List type="ordered" size="sm" spacing="xs" styles={{ itemWrapper: { display: 'inline' } }}>
                  {device.steps.map(step => (
                    <List.Item key={step.text}>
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
                    </List.Item>
                  ))}
                </List>
              </Accordion.Panel>
            </Accordion.Item>
          ))}
        </Accordion>
      </Stack>
    </Card>
  );
}
