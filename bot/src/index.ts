import {
  ActionRowBuilder,
  ButtonBuilder,
  ButtonStyle,
  Client,
  EmbedBuilder,
  Events,
  GatewayIntentBits,
  MessageFlags,
  ModalBuilder,
  Partials,
  TextInputBuilder,
  TextInputStyle,
  type Interaction,
  type Message,
  type MessageCreateOptions,
  type User,
} from 'discord.js';
import { api, ApiError, eventsAvailable, eventsProblem, type Submission } from './api';
import { commandHelp } from './commands';
import { config } from './config';

const client = new Client({
  intents: [GatewayIntentBits.Guilds, GatewayIntentBits.GuildMessages, GatewayIntentBits.MessageContent, GatewayIntentBits.GuildScheduledEvents, GatewayIntentBits.DirectMessages],
  partials: [Partials.Channel, Partials.GuildScheduledEvent, Partials.User],
  allowedMentions: { parse: [], repliedUser: false },
});

// A small burst permits registration's command → button → modal flow. Staff in a
// configured guild are exempt; DM users use the ordinary limit.
const cooldowns = new Map<string, { tokens: number; at: number }>();
function cooldown(userId: string, staff = false): number {
  if (staff) return 0;
  const now = Date.now();
  for (const [id, entry] of cooldowns) {
    if (now - entry.at > 60_000) cooldowns.delete(id);
  }
  const previous = cooldowns.get(userId) ?? { tokens: 4, at: now };
  const tokens = Math.min(4, previous.tokens + (now - previous.at) / 3000);
  if (tokens < 1) return Math.ceil((1 - tokens) * 3);
  if (cooldowns.size >= 10_000) cooldowns.delete(cooldowns.keys().next().value!);
  cooldowns.set(userId, { tokens: tokens - 1, at: now });
  return 0;
}

const guildAllowed = (guildId: string | null) => !config.guildId || !guildId || guildId === config.guildId;

// "purpose" encodes what to deliver after registration: event | equip | tpl:<slug>
type Purpose = string;
const templateFor = (p: Purpose) => (p === 'event' ? config.eventTemplate : p === 'equip' ? config.equipmentTemplate : p.slice(4));

/** dd.mm.yyyy in the bot's `TZ`. Discord's own timestamps would follow each reader's locale. */
function fmt(iso?: string | null) {
  if (!iso) return 'forever';
  const d = new Date(iso);
  return `${String(d.getDate()).padStart(2, '0')}.${String(d.getMonth() + 1).padStart(2, '0')}.${d.getFullYear()}`;
}

function linkRow(url: string, label = 'Open document') {
  return new ActionRowBuilder<ButtonBuilder>().addComponents(new ButtonBuilder().setStyle(ButtonStyle.Link).setURL(url).setLabel(label));
}

function registerRow(purpose: Purpose) {
  return new ActionRowBuilder<ButtonBuilder>().addComponents(
    new ButtonBuilder().setCustomId(`regbtn:${purpose}`).setStyle(ButtonStyle.Primary).setLabel('Register my name'),
  );
}

function registerModal(purpose: Purpose) {
  return new ModalBuilder()
    .setCustomId(`reg:${purpose}`)
    .setTitle('Register')
    .addComponents(
      new ActionRowBuilder<TextInputBuilder>().addComponents(
        new TextInputBuilder()
          .setCustomId('name')
          .setLabel('Your full legal name')
          .setPlaceholder('First and last name')
          .setStyle(TextInputStyle.Short)
          .setMinLength(3)
          .setMaxLength(120)
          .setRequired(true),
      ),
      new ActionRowBuilder<TextInputBuilder>().addComponents(
        new TextInputBuilder()
          .setCustomId('zip')
          .setLabel('Zip code')
          .setPlaceholder('Helps to tell people with the same name apart')
          .setStyle(TextInputStyle.Short)
          .setMinLength(3)
          .setMaxLength(10)
          .setRequired(true),
      ),
    );
}

function docEmbed(s: Submission, intro: string) {
  return new EmbedBuilder()
    .setTitle(s.template_name)
    .setDescription(
      `${intro}\n\nWhen you open the link you'll be asked for your **full name** as registered. The link is personal — don't share it.`,
    )
    .setColor(s.status === 'completed' ? 0x15803d : 0x2f5bd3)
    .addFields({ name: 'Status', value: s.valid ? `valid until ${fmt(s.valid_until)}` : s.status, inline: true });
}

async function notifyStaff(text: string, user: User) {
  if (!config.notifyChannelId) return;
  try {
    const ch = await client.channels.fetch(config.notifyChannelId);
    if (ch?.isSendable() && 'guildId' in ch && guildAllowed(ch.guildId as string)) {
      await ch.send({ content: text, allowedMentions: { parse: [], users: [user.id], repliedUser: false } });
    }
  } catch (e) {
    console.warn('notify failed', e);
  }
}

async function dm(user: User, payload: Parameters<User['send']>[0]): Promise<boolean> {
  try {
    await user.send(payload);
    return true;
  } catch {
    return false;
  }
}

type Outcome = { kind: 'valid'; sub: Submission } | { kind: 'need_name' } | { kind: 'link'; sub: Submission };

/** Checks the user's document for a purpose and returns a link if action is needed. */
async function resolve(user: User, purpose: Purpose): Promise<Outcome> {
  const template = templateFor(purpose);
  const status = await api.status(user.id, template);
  if (!status.registered) return { kind: 'need_name' };
  if (purpose === 'event' && status.valid && status.submission) return { kind: 'valid', sub: status.submission };
  const sub = await api.link(template, user.id, user.username);
  return { kind: 'link', sub };
}

function introFor(purpose: Purpose, sub: Submission, extra?: string) {
  if (purpose === 'event') return 'To take part in events you need a signed waiver (valid for a limited time). Please sign it here:';
  if (purpose === 'equip')
    return (extra ? `You received: **${extra}**\n` : '') + 'Please open your equipment form and add the items you received, then sign the new entries.';
  return sub.status === 'pending' ? 'Please fill in and sign this document:' : 'You can view or continue your document here:';
}

// -----------------------------------------------------------------------------------------

function isStaff(message: Message) {
  const member = message.member;
  if (!member) return false;
  if (config.adminRoleIds.length) return member.roles.cache.some((role) => config.adminRoleIds.includes(role.id));
  return member.permissions.has('ManageGuild');
}

async function privateReply(message: Message, payload: string | MessageCreateOptions) {
  const options = typeof payload === 'string' ? { content: payload } : payload;
  options.allowedMentions = { parse: [], repliedUser: false };
  if (!message.inGuild()) {
    await message.reply(options);
    return true;
  }
  if (!(await dm(message.author, options))) {
    await message.reply({ content: 'I could not DM you. Enable direct messages from server members to receive private replies.' });
    return false;
  }
  return true;
}

/** Bound both text and buttons, and keep every document's link available. */
async function documentReplies(message: Message, heading: string, submissions: Submission[]) {
  let content = '';
  let components: ActionRowBuilder<ButtonBuilder>[] = [];
  async function flush() {
    if (!content && !components.length) return true;
    const sent = await privateReply(message, { content: content || 'Documents', components });
    content = '';
    components = [];
    return sent;
  }
  // Chunk even unexpectedly long names/account lists without exceeding Discord's limit.
  for (const char of heading) {
    if (content.length + char.length > 1900 && !(await flush())) return;
    content += char;
  }
  if (!submissions.length) content += '\nNo documents.';
  for (const s of submissions) {
    const line = `\n• **${s.template_name.slice(0, 250)}** — ${s.valid ? `✅ valid until ${fmt(s.valid_until)}` : s.status === 'pending' ? '✍️ waiting for your signature' : s.status}`;
    if ((content.length + line.length > 1900 || components.length === 5) && !(await flush())) return;
    content += line;
    components.push(linkRow(s.url, s.template_name.slice(0, 70) || 'Open document'));
  }
  await flush();
}

function eventCommand(args: string, eventsUrl: URL) {
  const [action = '', id, ...extra] = args.toLowerCase().split(/\s+/);
  const url = new URL(eventsUrl);
  url.searchParams.set('calendar', 'shared');
  if (!id && ['', 'list', 'create'].includes(action)) {
    if (action === 'create') url.searchParams.set('action', 'create');
  } else if (id && extra.length === 0 && /^[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$/.test(id) && ['show', 'edit', 'cancel'].includes(action)) {
    url.searchParams.set('event', id);
    if (action !== 'show') url.searchParams.set('action', action);
  } else {
    return null;
  }
  return { content: 'Open the calendar with your authentik account.', components: [linkRow(url.toString(), 'Open calendar')] };
}

async function handleCommand(message: Message, command: string, args: string) {
  const user = message.author;
  const staff = isStaff(message);
  const reply = (payload: string | MessageCreateOptions) => privateReply(message, payload);
  const help = (intro?: string) => message.reply({
    content: commandHelp(staff, Boolean(config.apiKey), Boolean(config.eventsUrl), intro),
    allowedMentions: { parse: [], repliedUser: false },
  });
  if (command === 'help') return help();
  if (command === 'event' && config.eventsUrl) {
    const payload = eventCommand(args, config.eventsUrl);
    if (!payload) return help('Choose an event command below.');
    if (!(await eventsAvailable())) return reply('The calendar is currently unavailable. Try again later.');
    return reply(payload);
  }
  if (!config.apiKey) return help('Unknown command.');
  const askToRegister = (purpose: Purpose) =>
    reply({ content: 'Register your name and ZIP code to continue.', components: [registerRow(purpose)] });
  const [first, second, ...rest] = args.split(/\s+/);

  async function findMember(input: string | undefined) {
    const match = /^(?:<@!?(\d+)>|(\d+))$/.exec(input ?? '');
    if (!message.inGuild() || !match) return undefined;
    try {
      return (await message.guild.members.fetch(match[1] ?? match[2])).user;
    } catch (error) {
      if (error && typeof error === 'object' && 'code' in error && (error.code === 10007 || error.code === 10013)) return undefined;
      throw error;
    }
  }

  switch (command) {
    case 'register':
      return args ? help('Use !register without arguments to enter your details privately.') : askToRegister('none');

    case 'signup':
    case 'equipment': {
      if (command === 'equipment' && args) return help('Usage: !equipment');
      const purpose = command === 'signup' ? 'event' : 'equip';
      const out = await resolve(user, purpose);
      if (out.kind === 'need_name') return askToRegister(purpose);
      if (out.kind === 'valid')
        return reply({ content: `✅ You're all set${args ? ` for **${args}**` : ''} — your waiver is valid until ${fmt(out.sub.valid_until)}.` });
      return reply({ embeds: [docEmbed(out.sub, introFor(purpose, out.sub))], components: [linkRow(out.sub.url)] });
    }

    case 'documents': {
      if (args) return help('Usage: !documents');
      let view;
      try {
        view = await api.person(user.id);
      } catch (e) {
        if (e instanceof ApiError && e.status === 404) return askToRegister('none');
        throw e;
      }
      const subs = view.submissions.filter((s) => s.status !== 'revoked');
      if (!subs.length) return reply({ content: 'You have no documents yet.' });
      return documentReplies(message, `Registered as **${view.person.name}**`, subs);
    }

    case 'handout': {
      if (!staff) return message.reply('Staff only. Run this command in the server.');
      const target = await findMember(first);
      if (!target) return help('Usage: !handout @member [items]');
      const items = args.slice(first.length).trim();
      const out = await resolve(target, 'equip');
      if (out.kind === 'need_name') {
        const ok = await dm(target, {
          content: `You received equipment${items ? `: **${items}**` : ''}. Please register your full name so we can send you your equipment form.`,
          components: [registerRow('equip')],
        });
        return reply(ok ? `${target} is not registered yet — asked them via DM to register.` : `${target} is not registered and DMs are closed.`);
      }
      if (out.kind === 'link') {
        const ok = await dm(target, { embeds: [docEmbed(out.sub, introFor('equip', out.sub, items))], components: [linkRow(out.sub.url, 'Open equipment form')] });
        return reply(ok ? `📦 Sent the equipment form to ${target}.` : `Could not DM ${target}. Link: ${out.sub.url}`);
      }
      return reply('Unexpected state.');
    }

    case 'docs': {
      if (!staff) return message.reply('Staff only. Run this command in the server.');
      const status = first === 'status' && rest.length === 0;
      const send = first === 'send' && rest.length === 1;
      if (!status && !send) return help('Usage: !docs status @member or !docs send @member <template-slug>');
      const target = await findMember(second);
      if (!target) return help('Mention a member of this server or enter their Discord user ID.');
      if (status) {
        try {
          const v = await api.person(target.id);
          return documentReplies(message, `**${v.person.name}** (${v.discord_accounts.map((a) => a.discord_id).join(', ')})`, v.submissions);
        } catch (e) {
          if (e instanceof ApiError && e.status === 404) return reply({ content: `${target} is not registered.` });
          throw e;
        }
      }
      const [slug] = rest;
      const purpose = `tpl:${slug}`;
      const out = await resolve(target, purpose);
      if (out.kind === 'need_name') {
        const ok = await dm(target, { content: 'You have a document to sign. Please register your full name first.', components: [registerRow(purpose)] });
        return reply(ok ? `${target} is not registered yet — asked them via DM.` : `${target} is not registered and DMs are closed.`);
      }
      if (out.kind !== 'link') return reply('Unexpected state.');
      const ok = await dm(target, { embeds: [docEmbed(out.sub, introFor(purpose, out.sub))], components: [linkRow(out.sub.url)] });
      return reply(ok ? `Sent **${out.sub.template_name}** to ${target}.` : `Could not DM ${target}. Link: ${out.sub.url}`);
    }

    case 'link-account': {
      if (!staff) return message.reply('Staff only. Run this command in the server.');
      const oldId = first;
      if (!/^\d+$/.test(oldId) || rest.length) return help('Usage: !link-account <old-user-id> @new-member');
      const target = await findMember(second);
      if (!target) return help('Mention the replacement member or enter their Discord user ID.');
      const v = await api.linkAccounts(oldId, target.id, target.username);
      return reply({ content: `🔗 Linked ${target} to **${v.person.name}** (${v.submissions.length} documents kept).` });
    }
    default:
      return help('Unknown command.');
  }
}

client.on(Events.MessageCreate, async (message) => {
  if (message.author.bot || !message.content.startsWith('!')) return;
  if (!guildAllowed(message.guildId)) return;
  const input = message.content.slice(1).trim();
  const command = input.split(/\s+/, 1)[0];
  try {
    const wait = cooldown(message.author.id, isStaff(message));
    if (wait) {
      await privateReply(message, `Please wait ${wait} seconds before trying another command.`);
      return;
    }
    await handleCommand(message, command.toLowerCase(), input.slice(command.length).trim());
  } catch (error) {
    console.error('message command failed', error);
    const content = error instanceof ApiError ? error.message : 'Something went wrong. Please try again later.';
    await privateReply(message, { content }).catch(console.error);
  }
});

async function handleInteraction(i: Interaction) {
  if (i.isButton() && i.customId.startsWith('regbtn:')) return i.showModal(registerModal(i.customId.slice(7)));

  if (i.isModalSubmit() && i.customId.startsWith('reg:')) {
    await i.deferReply({ flags: MessageFlags.Ephemeral });
    const purpose = i.customId.slice(4);
    // a registered person keeps their name; the server refuses a different one
    const view = await api.register(i.user.id, i.fields.getTextInputValue('name').trim(), i.user.username, i.fields.getTextInputValue('zip').trim());
    const name = view.person.name;
    if (purpose === 'none') return i.editReply({ content: `✅ Registered as **${name}**.` });
    const out = await resolve(i.user, purpose);
    if (out.kind === 'valid') return i.editReply({ content: `✅ Registered as **${name}**. Your waiver is valid until ${fmt(out.sub.valid_until)}.` });
    if (out.kind === 'link') {
      return i.editReply({ content: `✅ Registered as **${name}**.`, embeds: [docEmbed(out.sub, introFor(purpose, out.sub))], components: [linkRow(out.sub.url)] });
    }
  }
}

client.on(Events.InteractionCreate, async (i) => {
  if (!config.apiKey || !guildAllowed(i.guildId)) return;
  if (!(i.isButton() && i.customId.startsWith('regbtn:')) && !(i.isModalSubmit() && i.customId.startsWith('reg:'))) return;
  try {
    const roles = i.member?.roles;
    const staff = Boolean(i.guildId && (config.adminRoleIds.length
      ? roles && (Array.isArray(roles) ? roles.some((id) => config.adminRoleIds.includes(id)) : roles.cache.some((role) => config.adminRoleIds.includes(role.id)))
      : i.memberPermissions?.has('ManageGuild')));
    const wait = cooldown(i.user.id, staff);
    if (wait) return await i.reply({ content: `Please wait ${wait} seconds before trying again.`, flags: MessageFlags.Ephemeral });
    await handleInteraction(i);
  } catch (e) {
    console.error(e);
    const msg = e instanceof ApiError ? `⚠️ ${e.message}` : '⚠️ Something went wrong. Please try again later.';
    if (i.isRepliable()) {
      if (i.deferred || i.replied) await i.editReply({ content: msg }).catch(() => {});
      else await i.reply({ content: msg, flags: MessageFlags.Ephemeral }).catch(() => {});
    }
  }
});

// Clicking "Interested" on a Discord scheduled event counts as signing up.
client.on(Events.GuildScheduledEventUserAdd, async (event, user) => {
  if (!config.apiKey || !config.watchScheduledEvents || !guildAllowed(event.guildId) || user.bot) return;
  if (cooldown(user.id)) return;
  try {
    const name = event.name ?? 'the event';
    const out = await resolve(user, 'event');
    if (out.kind === 'valid') return;
    const ok =
      out.kind === 'need_name'
        ? await dm(user, { content: `Thanks for signing up for **${name}**! Please register your full name so we can send you the waiver to sign.`, components: [registerRow('event')] })
        : await dm(user, { content: `Thanks for signing up for **${name}**!`, embeds: [docEmbed(out.sub, introFor('event', out.sub))], components: [linkRow(out.sub.url, 'Sign waiver')] });
    if (!ok) await notifyStaff(`⚠️ ${user} signed up for **${name}** but has no valid waiver and their DMs are closed.`, user);
  } catch (e) {
    console.error('scheduled event handler', e);
  }
});

client.once(Events.ClientReady, async (c) => {
  console.log(`Logged in as ${c.user.tag}. Listening for ! commands.`);
});
if (config.eventsUrl) {
  const problem = await eventsProblem();
  if (problem) {
    console.error(`Event commands require a reachable calendar connected to pdfsign: ${problem}`);
    process.exit(1);
  }
}
await client.login(config.token);
