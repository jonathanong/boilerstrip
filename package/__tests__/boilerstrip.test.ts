import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { describe, it, expect } from 'vitest'
import { learn, convert, convertMany, type Removals } from '../index'

const FIXTURES = join(__dirname, '../../fixtures')

function readFixture(path: string): Buffer {
  return readFileSync(join(FIXTURES, path))
}

function buf(s: string): Buffer {
  return Buffer.from(s, 'utf-8')
}

describe('learn', () => {
  it('detects shared selectors from site_a', async () => {
    const pages = ['page1.html', 'page2.html', 'page3.html'].map((f) =>
      readFixture(`learn/site_a/${f}`),
    )
    const removals = await learn(pages)
    expect(removals.cssSelectorsToRemove).toContain('.site-nav')
    expect(removals.cssSelectorsToRemove).toContain('#site-footer')
  })

  it('throws when fewer than 2 pages are provided', async () => {
    await expect(learn([buf('<html></html>')])).rejects.toThrow()
  })

  it('returns css selectors and html snippets fields', async () => {
    const pages = [
      '<html><body><nav class="site-nav">Menu</nav><main>Page 1</main></body></html>',
      '<html><body><nav class="site-nav">Menu</nav><main>Page 2</main></body></html>',
    ].map(buf)
    const removals = await learn(pages)
    expect(Array.isArray(removals.cssSelectorsToRemove)).toBe(true)
    expect(Array.isArray(removals.htmlToRemove)).toBe(true)
  })

  it('accepts custom boilerplate patterns via options', async () => {
    const pages = [
      '<html><body><p class="ad">Buy now for great savings today!</p><main>Page 1 content</main></body></html>',
      '<html><body><p class="ad">Buy now for great savings today!</p><main>Page 2 content</main></body></html>',
    ].map(buf)
    const removals = await learn(pages, { boilerplatePatterns: ['buy now'] })
    expect(removals.cssSelectorsToRemove).toContain('.ad')
  })

  it('accepts max_selector_matches_per_page override', async () => {
    const pages = [
      '<html><body><nav class="site-nav">Menu</nav><main>Page 1</main></body></html>',
      '<html><body><nav class="site-nav">Menu</nav><main>Page 2</main></body></html>',
    ].map(buf)
    const removals = await learn(pages, { maxSelectorMatchesPerPage: 50 })
    expect(Array.isArray(removals.cssSelectorsToRemove)).toBe(true)
  })

  it('rejects with indexed error when a buffer is invalid UTF-8', async () => {
    const valid = buf('<html><body><nav class="site-nav">Menu</nav><main>Page 1</main></body></html>')
    const invalid = Buffer.from([0xff, 0xfe])
    await expect(learn([valid, invalid, valid])).rejects.toThrow(/learn\[1\]/)
  })
})

describe('convert', () => {
  it('converts basic HTML to markdown', async () => {
    const html = readFixture('convert/basic_article.html')
    const result = await convert(html)
    expect(result.content).toContain('Getting Started')
  })

  it('strips boilerplate when removals are provided via options', async () => {
    const pages = [
      '<html><body><nav class="nav">Menu</nav><main>Page 1 content</main></body></html>',
      '<html><body><nav class="nav">Menu</nav><main>Page 2 content</main></body></html>',
    ].map(buf)
    const removals: Removals = await learn(pages)
    const html = buf(
      '<html><body><nav class="nav">Menu</nav><main>Article content</main></body></html>',
    )
    const result = await convert(html, { removals })
    expect(result.content).not.toContain('Menu')
    expect(result.content).toContain('Article content')
  })

  it('converts without options', async () => {
    const html = buf('<html><body><main><h1>Hello</h1><p>World</p></main></body></html>')
    const result = await convert(html)
    expect(result.content).toContain('Hello')
    expect(result.content).toContain('World')
  })

  it('applies content_selectors option', async () => {
    const html = buf(
      '<html><body><nav>Nav</nav><article><h1>Article heading</h1></article></body></html>',
    )
    const result = await convert(html, { contentSelectors: ['article'] })
    expect(result.content).toContain('Article heading')
    expect(result.content).not.toContain('Nav')
  })

  it('removes links matching href prefix via options', async () => {
    const html = buf(
      '<html><body><main><a href="javascript:void(0)">Click</a><a href="/safe">Safe</a></main></body></html>',
    )
    const result = await convert(html, { linkHrefsToRemove: ['javascript:'] })
    expect(result.content).not.toContain('javascript:')
    expect(result.content).toContain('Safe')
  })

  it('applies text density filter via options', async () => {
    const longFooter = 'Footer text '.repeat(30)
    const html = buf(
      `<html><body><footer>${longFooter}</footer><article>Real content here</article></body></html>`,
    )
    const removals: Removals = { cssSelectorsToRemove: ['footer'], htmlToRemove: [] }
    const result = await convert(html, { removals, useTextDensityFilter: true })
    expect(result.content).not.toContain('Footer text')
    expect(result.content).toContain('Real content')
  })

  it('escapes text that looks like Markdown only when asked', async () => {
    const html = buf('<p>5 * 3 &lt;b&gt; <b>bold</b></p>')
    expect((await convert(html)).content).toBe('5 * 3 <b> **bold**')
    expect((await convert(html, { escapeText: true })).content).toBe('5 \\* 3 \\<b> **bold**')
  })

  it('returns metadata fields', async () => {
    const html = buf(`<html lang="en">
      <head>
        <title>My Page</title>
        <meta name="description" content="A test page" />
        <link rel="canonical" href="https://example.com/page" />
        <link rel="me" href="https://example.com/author" />
      </head>
      <body><main><p>Content here</p></main></body>
    </html>`)
    const result = await convert(html)
    expect(result.title).toBe('My Page')
    expect(result.lang).toBe('en')
    expect(result.canonicalUrl).toBe('https://example.com/page')
    expect(result.meta.description).toBe('A test page')
    expect(result.link.me).toBe('https://example.com/author')
  })

  it('rejects non-UTF-8 Buffer input', async () => {
    const invalid = Buffer.from([0xff, 0xfe, 0x00])
    await expect(convert(invalid)).rejects.toThrow()
  })

  it('preserves non-ASCII and emoji content', async () => {
    const html = buf(
      '<html><body><main><p>日本語テスト 🎉 مرحبا</p></main></body></html>',
    )
    const result = await convert(html)
    expect(result.content).toContain('日本語テスト')
    expect(result.content).toContain('🎉')
    expect(result.content).toContain('مرحبا')
  })

  it('handles 50 concurrent convert calls', async () => {
    const htmls = Array.from(
      { length: 50 },
      (_, i) =>
        buf(
          `<html><body><main><h1>Page ${i}</h1><p>Content for page number ${i}</p></main></body></html>`,
        ),
    )
    const results = await Promise.all(htmls.map((h) => convert(h)))
    expect(results).toHaveLength(50)
    for (let i = 0; i < 50; i++) {
      expect(results[i].content).toContain(`Page ${i}`)
    }
  })
})

describe('convertMany', () => {
  it('processes multiple HTML buffers in one call', async () => {
    const htmls = [
      buf('<html><body><main><h1>Page One</h1><p>First content</p></main></body></html>'),
      buf('<html><body><main><h1>Page Two</h1><p>Second content</p></main></body></html>'),
      buf('<html><body><main><h1>Page Three</h1><p>Third content</p></main></body></html>'),
    ]
    const results = await convertMany(htmls)
    expect(results).toHaveLength(3)
    expect(results[0].content).toContain('Page One')
    expect(results[1].content).toContain('Page Two')
    expect(results[2].content).toContain('Page Three')
  })

  it('returns empty array for empty input', async () => {
    const results = await convertMany([])
    expect(results).toHaveLength(0)
  })

  it('rejects with indexed error when a buffer is invalid UTF-8', async () => {
    const valid = buf('<html><body><p>ok</p></body></html>')
    const invalid = Buffer.from([0xff, 0xfe])
    await expect(convertMany([valid, invalid, valid])).rejects.toThrow(/convertMany\[1\]/)
  })

  it('applies shared options to all documents', async () => {
    const htmls = [
      buf('<html><body><nav class="nav">Menu</nav><main>Doc One</main></body></html>'),
      buf('<html><body><nav class="nav">Menu</nav><main>Doc Two</main></body></html>'),
    ]
    const results = await convertMany(htmls, {
      cssSelectorsToRemove: ['.nav'],
    })
    expect(results[0].content).not.toContain('Menu')
    expect(results[1].content).not.toContain('Menu')
    expect(results[0].content).toContain('Doc One')
    expect(results[1].content).toContain('Doc Two')
  })
})
