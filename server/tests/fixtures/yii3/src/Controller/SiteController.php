<?php

declare(strict_types=1);

namespace App\Controller;

use App\Model\Post;
use App\Repository\PostRepositoryInterface;
use Yiisoft\Router\UrlGeneratorInterface;
use Yiisoft\Translator\TranslatorInterface;
use Yiisoft\Yii\View\Renderer\WebViewRenderer;

final class SiteController
{
    public function index(UrlGeneratorInterface $urlGenerator): string
    {
        return $urlGenerator->generate('blog/index');
    }

    public function details(
        UrlGeneratorInterface $urlGenerator,
        WebViewRenderer $viewRenderer,
        TranslatorInterface $translator,
        PostRepositoryInterface $repository,
        Post $post,
    ): string {
        $badUrl = $urlGenerator->generate('missing/route');
        $greeting = $translator->translate('hello', category: 'app');
        $title = $post->title;
        return $viewRenderer->withViewPath('@views/site')->render('index');
    }
}
