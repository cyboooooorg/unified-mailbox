import { mount } from 'svelte';
import '../../src/lib/ui/tokens.css';
import '../../src/lib/ui/base.css';
import Gallery from './Gallery.svelte';

mount(Gallery, { target: document.getElementById('app')! });
